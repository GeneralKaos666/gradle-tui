use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gradle::project::EntryPoint;
use crate::model::TaskList;

const WATCHED_FILES: [&str; 7] = [
    "settings.gradle",
    "settings.gradle.kts",
    "build.gradle",
    "build.gradle.kts",
    "gradle.properties",
    "gradle/libs.versions.toml",
    "gradle/wrapper/gradle-wrapper.properties",
];

#[derive(Debug, Clone)]
pub struct Cache {
    base: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    schema: u32,
    entry: String,
    fingerprint: Vec<(String, u64)>,
    list: TaskList,
    #[serde(default)]
    warning: Option<String>,
}

impl Cache {
    pub fn new(base: PathBuf) -> Cache {
        Cache { base }
    }

    pub fn user() -> Cache {
        let base = dirs::cache_dir()
            .map(|dir| dir.join("gradle-tui"))
            .unwrap_or_else(|| std::env::temp_dir().join("gradle-tui"));
        Cache::new(base)
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        let absolute = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut hasher = Sha256::new();
        hasher.update(absolute.as_os_str().as_encoded_bytes());
        let digest = hasher.finalize();
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        self.base.join(format!("tasks-{hex}.json"))
    }

    #[cfg(test)]
    pub fn load(&self, root: &Path, entry: &EntryPoint) -> Option<TaskList> {
        self.load_with_warning(root, entry).map(|(list, _)| list)
    }

    pub fn load_with_warning(
        &self,
        root: &Path,
        entry: &EntryPoint,
    ) -> Option<(TaskList, Option<String>)> {
        let bytes = fs::read(self.path(root)).ok()?;
        let file: CacheFile = serde_json::from_slice(&bytes).ok()?;
        if file.schema != 1
            || file.list.schema != 1
            || file.entry != entry.label()
            || file.fingerprint != fingerprint(root)
        {
            return None;
        }
        Some((file.list, file.warning))
    }

    #[cfg(test)]
    pub fn store(&self, root: &Path, entry: &EntryPoint, list: &TaskList) -> anyhow::Result<()> {
        self.store_with_warning(root, entry, list, None)
    }

    pub fn store_with_warning(
        &self,
        root: &Path,
        entry: &EntryPoint,
        list: &TaskList,
        warning: Option<String>,
    ) -> anyhow::Result<()> {
        let file = CacheFile {
            schema: 1,
            entry: entry.label(),
            fingerprint: fingerprint(root),
            list: list.clone(),
            warning,
        };
        let path = self.path(root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating cache dir {}", parent.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec(&file)?)
            .with_context(|| format!("writing cache {}", tmp.display()))?;
        fs::rename(&tmp, &path).with_context(|| format!("moving cache into {}", path.display()))?;
        Ok(())
    }
}

fn mtime_nanos(path: &Path) -> u64 {
    path.metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

pub fn fingerprint(root: &Path) -> Vec<(String, u64)> {
    let mut watched: Vec<PathBuf> = WATCHED_FILES.iter().map(|name| root.join(name)).collect();
    if let Ok(entries) = fs::read_dir(root) {
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        children.sort();
        for child in children {
            watched.push(child.join("build.gradle"));
            watched.push(child.join("build.gradle.kts"));
        }
    }
    watched
        .into_iter()
        .map(|path| {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string();
            (relative, mtime_nanos(&path))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;
    use tempfile::TempDir;

    fn list() -> TaskList {
        serde_json::from_str(r#"{"schema":1,"root":"/p","tasks":[
          {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false}]}"#)
            .unwrap()
    }

    fn entry(root: &Path) -> EntryPoint {
        EntryPoint::OnPath(root.join("bin/gradle"))
    }

    #[test]
    fn cache_path_is_hashed_and_stable() {
        let dir = TempDir::new().unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        let p1 = cache.path(Path::new("/home/u/proj"));
        let p2 = cache.path(Path::new("/home/u/proj"));
        assert_eq!(p1, p2);
        assert!(p1.to_string_lossy().starts_with('/'));
        assert!(!p1.to_string_lossy().contains("proj"));
        assert!(p1.to_string_lossy().ends_with(".json"));
    }

    #[test]
    fn store_then_load_round_trips() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        let loaded = cache.load(&root, &entry(&root)).unwrap();
        assert_eq!(loaded.tasks.len(), 1);
    }

    #[test]
    fn load_is_none_after_a_watched_file_changes() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        thread::sleep(Duration::from_millis(10));
        fs::write(root.join("build.gradle.kts"), "").unwrap();
        assert!(cache.load(&root, &entry(&root)).is_none());
    }

    #[test]
    fn load_is_none_for_a_different_entry_point() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        let other = EntryPoint::Wrapper(root.join("gradlew"));
        assert!(cache.load(&root, &other).is_none());
    }

    #[test]
    fn warning_survives_a_cache_round_trip() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache
            .store_with_warning(&root, &entry(&root), &list(), Some("fell back".to_string()))
            .unwrap();
        let (loaded, warning) = cache.load_with_warning(&root, &entry(&root)).unwrap();
        assert_eq!(loaded.tasks.len(), 1);
        assert_eq!(warning.as_deref(), Some("fell back"));
    }

    #[test]
    fn cache_with_wrong_inner_schema_is_ignored() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        let path = cache.path(&root);
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["list"]["schema"] = serde_json::json!(99);
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(cache.load(&root, &entry(&root)).is_none());
    }

    #[test]
    fn corrupt_cache_is_ignored() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        let path = cache.path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{not json").unwrap();
        assert!(cache.load(&root, &entry(&root)).is_none());
    }
}

#[cfg(test)]
mod smoke_tests {
    use super::*;
    use crate::gradle::project::find_project;

    #[test]
    #[ignore]
    fn loads_a_real_project_cache() {
        let dir = std::env::var("GRADLE_TUI_SMOKE_DIR").expect("set GRADLE_TUI_SMOKE_DIR");
        let project = find_project(
            std::path::Path::new(&dir),
            std::env::var_os("PATH").as_deref(),
        )
        .unwrap();
        let cache = Cache::user();
        eprintln!(
            "path={} exists={}",
            cache.path(&project.root).display(),
            cache.path(&project.root).exists()
        );
        eprintln!("entry={}", project.entry.label());
        eprintln!("fingerprint={:?}", fingerprint(&project.root));
        eprintln!(
            "loaded={:?}",
            cache
                .load(&project.root, &project.entry)
                .map(|list| list.tasks.len())
        );
    }
}
