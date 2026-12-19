use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gradle::project::EntryPoint;
use crate::model::TaskList;

const WATCHED_NAMES: [&str; 6] = [
    "settings.gradle",
    "settings.gradle.kts",
    "build.gradle",
    "build.gradle.kts",
    "gradle.properties",
    "libs.versions.toml",
];
const WATCHED_WRAPPER: &str = "gradle-wrapper.properties";
const IGNORED_DIRS: [&str; 10] = [
    "build",
    ".gradle",
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    ".idea",
    ".kotlin",
    "generated",
];
const SOURCE_DIRS: [&str; 10] = [
    "src",
    "res",
    "assets",
    "resources",
    "java",
    "kotlin",
    "test",
    "androidTest",
    "testFixtures",
    "main",
];
const CONVENTION_DIRS: [&str; 4] = [
    "buildSrc",
    "build-logic",
    "build-plugins",
    "convention-plugins",
];
const MAX_FINGERPRINT_DEPTH: usize = 12;
const MAX_FINGERPRINT_FILES: usize = 20_000;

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
        self.base.join(format!("tasks-{}.json", project_key(root)))
    }

    pub fn base(&self) -> &Path {
        &self.base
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
            || file.fingerprint != fingerprint(root, entry)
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
            fingerprint: fingerprint(root, entry),
            list: list.clone(),
            warning,
        };
        let path = self.path(root);
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .with_context(|| format!("creating cache dir {}", parent.display()))?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("creating temporary cache in {}", parent.display()))?;
        tmp.write_all(&serde_json::to_vec(&file)?)
            .with_context(|| format!("writing cache for {}", path.display()))?;
        tmp.persist(&path)
            .map_err(|error| error.error)
            .with_context(|| format!("moving cache into {}", path.display()))?;
        Ok(())
    }
}

pub fn project_key(root: &Path) -> String {
    let absolute = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(absolute.as_os_str().as_encoded_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn mtime_nanos(path: &Path) -> u64 {
    path.metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

fn watched_file(path: &Path, watch_sources: bool) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if WATCHED_NAMES.contains(&name) || name == WATCHED_WRAPPER {
        return true;
    }
    watch_sources
        && matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("kt" | "kts" | "java" | "groovy")
        )
}

fn collect_watched_files(
    dir: &Path,
    depth: usize,
    watch_sources: bool,
    watched: &mut Vec<PathBuf>,
) {
    if depth > MAX_FINGERPRINT_DEPTH || watched.len() >= MAX_FINGERPRINT_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        if watched.len() >= MAX_FINGERPRINT_FILES {
            return;
        }
        let Ok(file_type) = fs::symlink_metadata(&path).map(|meta| meta.file_type()) else {
            continue;
        };
        if file_type.is_dir() {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if name.starts_with('.') || IGNORED_DIRS.contains(&name) {
                continue;
            }
            if !watch_sources && SOURCE_DIRS.contains(&name) {
                continue;
            }
            let child_watch_sources = watch_sources || CONVENTION_DIRS.contains(&name);
            collect_watched_files(&path, depth + 1, child_watch_sources, watched);
        } else if file_type.is_file() && watched_file(&path, watch_sources) {
            watched.push(path);
        }
    }
}

pub fn fingerprint(root: &Path, entry: &EntryPoint) -> Vec<(String, u64)> {
    let mut watched = Vec::new();
    let root_watches_sources = root
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| CONVENTION_DIRS.contains(&name));
    collect_watched_files(root, 0, root_watches_sources, &mut watched);

    let entry_path = entry.path().to_path_buf();
    watched.push(entry_path.clone());
    watched.sort();
    watched.dedup();

    watched
        .into_iter()
        .map(|path| {
            let key = if path == entry_path {
                format!("entry:{}:{}", entry.label(), path.display())
            } else {
                path.strip_prefix(root)
                    .unwrap_or(&path)
                    .display()
                    .to_string()
            };
            (key, mtime_nanos(&path))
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
    fn project_key_is_stable_hex_and_cache_base_is_exposed() {
        let dir = TempDir::new().unwrap();
        let base = dir.path().join("cache");
        let cache = Cache::new(base.clone());
        let key = crate::cache::project_key(dir.path());
        assert_eq!(key, crate::cache::project_key(dir.path()));
        assert_eq!(key.len(), 64);
        assert!(
            key.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(cache.base(), base.as_path());
        assert!(
            cache
                .path(dir.path())
                .ends_with(format!("tasks-{key}.json"))
        );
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
    fn load_is_none_after_a_nested_build_file_changes() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        let nested = root.join("app/nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        fs::write(nested.join("build.gradle.kts"), "").unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        thread::sleep(Duration::from_millis(10));
        fs::write(nested.join("build.gradle.kts"), "plugins { base }\n").unwrap();
        assert!(cache.load(&root, &entry(&root)).is_none());
    }

    #[test]
    fn load_is_none_after_a_buildsrc_source_changes() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        let plugin = root.join("buildSrc/src/main/kotlin/Plugins.kt");
        fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        fs::write(&plugin, "class Plugins\n").unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        thread::sleep(Duration::from_millis(10));
        fs::write(&plugin, "class Plugins2\n").unwrap();
        assert!(cache.load(&root, &entry(&root)).is_none());
    }

    #[test]
    fn normal_source_changes_do_not_invalidate_the_cache() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        let source = root.join("src/main/kotlin/App.kt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        fs::write(&source, "class App\n").unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        thread::sleep(Duration::from_millis(10));
        fs::write(&source, "class App2\n").unwrap();
        assert!(cache.load(&root, &entry(&root)).is_some());
    }

    #[test]
    fn load_is_none_after_the_entry_point_changes() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("bin/gradle"), "#!/bin/sh\n").unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        cache.store(&root, &entry(&root), &list()).unwrap();
        thread::sleep(Duration::from_millis(10));
        fs::write(root.join("bin/gradle"), "#!/bin/sh\nexit 0\n").unwrap();
        assert!(cache.load(&root, &entry(&root)).is_none());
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
        eprintln!(
            "fingerprint={:?}",
            fingerprint(&project.root, &project.entry)
        );
        eprintln!(
            "loaded={:?}",
            cache
                .load(&project.root, &project.entry)
                .map(|list| list.tasks.len())
        );
    }
}
