use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::cache::project_key;
use crate::model::TaskList;

const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskUsage {
    pub run_count: u64,
    pub last_run: u64,
    pub pinned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub tasks: BTreeMap<String, TaskUsage>,
}

#[derive(Serialize, Deserialize)]
struct UsageFile {
    schema: u32,
    #[serde(default)]
    tasks: BTreeMap<String, TaskUsage>,
}

pub struct UsageStore {
    base: PathBuf,
}

impl UsageStore {
    pub fn new(base: PathBuf) -> UsageStore {
        UsageStore { base }
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        self.base.join(format!("usage-{}.json", project_key(root)))
    }

    pub fn load(&self, root: &Path) -> Usage {
        let Ok(bytes) = fs::read(self.path(root)) else {
            return Usage::default();
        };
        let Ok(file) = serde_json::from_slice::<UsageFile>(&bytes) else {
            return Usage::default();
        };
        if file.schema != SCHEMA {
            return Usage::default();
        }
        Usage { tasks: file.tasks }
    }

    pub fn store(&self, root: &Path, usage: &Usage) -> anyhow::Result<()> {
        let file = UsageFile {
            schema: SCHEMA,
            tasks: usage.tasks.clone(),
        };
        let path = self.path(root);
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .with_context(|| format!("creating usage dir {}", parent.display()))?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("creating temporary usage file in {}", parent.display()))?;
        tmp.write_all(&serde_json::to_vec(&file)?)
            .with_context(|| format!("writing usage for {}", path.display()))?;
        tmp.persist(&path)
            .map_err(|error| error.error)
            .with_context(|| format!("moving usage into {}", path.display()))?;
        Ok(())
    }
}

impl Usage {
    pub fn record(&mut self, path: &str, now: u64) {
        let entry = self.tasks.entry(path.to_string()).or_default();
        entry.run_count += 1;
        entry.last_run = now;
    }

    pub fn toggle_pin(&mut self, path: &str) {
        let entry = self.tasks.entry(path.to_string()).or_default();
        entry.pinned = !entry.pinned;
        if !entry.pinned && entry.run_count == 0 {
            self.tasks.remove(path);
        }
    }

    pub fn retain_paths(&mut self, tasks: &TaskList) -> bool {
        let known: HashSet<&str> = tasks.tasks.iter().map(|task| task.path.as_str()).collect();
        let before = self.tasks.len();
        self.tasks.retain(|path, _| known.contains(path.as_str()));
        self.tasks.len() != before
    }

    pub fn entry(&self, path: &str) -> Option<&TaskUsage> {
        self.tasks.get(path)
    }

    pub fn is_pinned(&self, path: &str) -> bool {
        self.tasks.get(path).is_some_and(|entry| entry.pinned)
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Task, TaskList};
    use tempfile::TempDir;

    fn paths_list(paths: &[&str]) -> TaskList {
        let tasks = paths
            .iter()
            .map(|path| Task {
                project_path: ":".into(),
                name: path.trim_start_matches(':').into(),
                path: (*path).into(),
                group: Some("build".into()),
                description: None,
                internal: false,
            })
            .collect();
        TaskList {
            schema: 1,
            root: "/p".into(),
            gradle_version: None,
            tasks,
        }
    }

    #[test]
    fn missing_usage_loads_empty() {
        let dir = TempDir::new().unwrap();
        let store = UsageStore::new(dir.path().join("cache"));
        assert_eq!(store.load(dir.path()), Usage::default());
    }

    #[test]
    fn usage_path_is_root_scoped_and_stable() {
        let dir = TempDir::new().unwrap();
        let store = UsageStore::new(dir.path().join("cache"));
        let root_a = dir.path().join("a");
        let root_b = dir.path().join("b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        assert_eq!(store.path(&root_a), store.path(&root_a));
        assert_ne!(store.path(&root_a), store.path(&root_b));
        assert_eq!(
            store.path(&root_a).file_name().unwrap().to_str().unwrap(),
            format!("usage-{}.json", crate::cache::project_key(&root_a))
        );
    }

    #[test]
    fn store_then_load_round_trips() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let store = UsageStore::new(dir.path().join("cache"));
        let mut usage = Usage::default();
        usage.record(":app:test", 100);
        usage.toggle_pin(":app:test");
        store.store(&root, &usage).unwrap();
        let loaded = store.load(&root);
        assert_eq!(loaded.entry(":app:test").unwrap().run_count, 1);
        assert_eq!(loaded.entry(":app:test").unwrap().last_run, 100);
        assert!(loaded.is_pinned(":app:test"));
    }

    #[test]
    fn corrupt_or_wrong_schema_usage_loads_empty() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let store = UsageStore::new(dir.path().join("cache"));
        let path = store.path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(store.load(&root), Usage::default());
        std::fs::write(&path, br#"{"schema":2,"tasks":{}}"#).unwrap();
        assert_eq!(store.load(&root), Usage::default());
    }

    #[test]
    fn record_updates_count_timestamp_and_preserves_pin() {
        let mut usage = Usage::default();
        usage.record(":app:test", 100);
        usage.toggle_pin(":app:test");
        usage.record(":app:test", 200);
        let entry = usage.entry(":app:test").unwrap();
        assert_eq!(entry.run_count, 2);
        assert_eq!(entry.last_run, 200);
        assert!(entry.pinned);
    }

    #[test]
    fn toggle_pin_creates_and_removes_unrun_entry() {
        let mut usage = Usage::default();
        usage.toggle_pin(":app:test");
        assert!(usage.is_pinned(":app:test"));
        assert_eq!(usage.entry(":app:test").unwrap().run_count, 0);
        usage.toggle_pin(":app:test");
        assert!(usage.entry(":app:test").is_none());
    }

    #[test]
    fn retain_paths_prunes_missing_tasks_and_reports_change() {
        let mut usage = Usage::default();
        usage.record(":a", 1);
        usage.record(":b", 2);
        usage.toggle_pin(":b");
        assert!(usage.retain_paths(&paths_list(&[":a"])));
        assert!(usage.entry(":a").is_some());
        assert!(usage.entry(":b").is_none());
        assert!(!usage.retain_paths(&paths_list(&[":a"])));
    }
}
