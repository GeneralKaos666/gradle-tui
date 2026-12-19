# Pinned/Recent Tasks and Build Insight Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add per-project pinned/recent task promotion and live Gradle build insight to `gradle-tui`.

**Architecture:** A new `usage` module persists per-project pin/run data in the existing cache directory using the shared cache root key; `App` builds display rows with synthetic `Pinned`/`Recent` sections and handles a `TogglePin` action. A new pure `insight` parser consumes log lines; `App` tracks progress and duration, and the UI renders progress/failure/duration in the output title and status bar.

**Tech Stack:** Rust 2024, `ratatui` 0.30, `crossterm` 0.29, `serde`/`serde_json`, `anyhow`, `dirs`, `sha2`, `tempfile`, `unicode-width`. No new dependencies.

**Spec:** `docs/specs/2026-12-18-recent-tasks-and-build-insight-design.md`

## Global Constraints

- Rust edition 2024; `rust-version = "1.88"`.
- No async runtime; threads plus `std::sync::mpsc` only.
- Never write into the target project. Task cache and usage live under the cache directory (`~/.cache/gradle-tui/` on Linux and Termux).
- Dependency list is closed: add no crates.
- Every commit is signed: use `git commit -S -m "<message>"` and verify with `git verify-commit HEAD` plus `git log -1 --show-signature --format='%h %G?'` (`G`).
- Conventional Commits, subject at most 72 characters, imperative mood.
- No `unwrap()` in non-test code except on values just constructed; tests may unwrap.
- Existing discovery, runner, cancellation, terminal restore, and zero-sized resize behavior stays intact.
- User-visible keys/behavior updates go into `README.md` and `src/ui/help.rs`.
- Existing test strings containing `exit 0` / `cancelled` remain substrings of the new labels.

## Review Focus

1. A usage record with `runCount > 0` and `lastRun == 0` must not be promoted to Recent — covered by Task 3 `zero_last_run_record_is_not_recent`.
2. A pinned internal task must stay hidden while internal tasks are off, then appear once under Pinned when toggled — covered by Task 3 `pinned_internal_task_obeys_internal_toggle`.
3. A non-empty filter query must suppress Pinned/Recent sections and preserve existing score ordering — covered by Task 3 `filter_query_suppresses_promoted_sections`.
4. A failure reported only by `Execution failed for task '...'` must still identify the failed task, including ANSI-colored lines — covered by Task 4 `failure_summary_and_execution_failed_extract_task_without_task_line` and `strips_ansi_from_progress_and_failure_lines`.
5. Long failure/progress titles must clip cleanly on tiny frames, and cancelled runs must not render the FAILED suffix — covered by Task 6 `long_failure_title_does_not_panic_on_tiny_frame` and `cancelled_run_does_not_show_failure_suffix`.

## File Structure

- `src/cache.rs`: shared root key, cache base accessor.
- `src/usage.rs`: usage schema, persistence, pin/record/prune operations.
- `src/insight.rs`: pure Gradle output parser.
- `src/ui/ansi.rs`: plain-text extraction helper for parser use.
- `src/app.rs`: usage/insight state, display ordering, pin action, duration.
- `src/input.rs`: `p` -> `Action::TogglePin`.
- `src/ui/tasks.rs`: render app-provided section labels.
- `src/ui/log.rs`: progress/failure text in output pane title.
- `src/ui/status.rs`: run duration formatting and labels.
- `src/ui/help.rs`, `README.md`, `CONTRIBUTING.md`: user/developer docs.
- `src/main.rs`: module declarations, usage store attachment/loading.

---

### Task 1: Usage storage and shared cache root key

**Files:**
- Create: `src/usage.rs`
- Modify: `src/cache.rs`, `src/main.rs` (`mod usage;`)
- Test: inline `#[cfg(test)] mod tests` in `src/usage.rs` and `src/cache.rs`

**Interfaces:**
- Consumes: `crate::model::{Task, TaskList}`.
- Produces:
  - `cache::project_key(root: &Path) -> String`
  - `Cache::base(&self) -> &Path`
  - `UsageStore { base: PathBuf }` with `new(base: PathBuf) -> UsageStore`, `path(&self, root: &Path) -> PathBuf`, `load(&self, root: &Path) -> Usage`, `store(&self, root: &Path, usage: &Usage) -> anyhow::Result<()>`
  - `Usage { pub tasks: BTreeMap<String, TaskUsage> }` with `record(&mut self, path: &str, now: u64)`, `toggle_pin(&mut self, path: &str)`, `retain_paths(&mut self, tasks: &TaskList) -> bool`, `entry(&self, path: &str) -> Option<&TaskUsage>`, `is_pinned(&self, path: &str) -> bool`
  - `TaskUsage { pub run_count: u64, pub last_run: u64, pub pinned: bool }`
  - `usage::unix_now() -> u64`

- [ ] **Step 1: Write failing usage and cache tests**

Add to `src/usage.rs` (`#[cfg(test)] mod tests`):

```rust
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
```

Add to `src/cache.rs` tests:

```rust
#[test]
fn project_key_is_stable_hex_and_cache_base_is_exposed() {
    let dir = TempDir::new().unwrap();
    let base = dir.path().join("cache");
    let cache = Cache::new(base.clone());
    let key = crate::cache::project_key(dir.path());
    assert_eq!(key, crate::cache::project_key(dir.path()));
    assert_eq!(key.len(), 64);
    assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(cache.base(), base.as_path());
    assert!(cache.path(dir.path()).ends_with(format!("tasks-{key}.json")));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test usage::tests cache::tests::project_key`
Expected: FAIL — `usage` module/types or `project_key` / `Cache::base` missing.

- [ ] **Step 3: Implement cache helpers and usage module**

In `src/cache.rs`:
- Extract `pub fn project_key(root: &Path) -> String` (canonicalize root or use it as-is, SHA-256, lowercase hex; same logic currently in `Cache::path`).
- Use `project_key(root)` in `Cache::path`.
- Add `pub fn base(&self) -> &Path { &self.base }`.

In `src/usage.rs`:
- `SCHEMA = 1`.
- `TaskUsage` with `#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]` and `#[serde(rename_all = "camelCase", default)]`.
- `Usage` derives `Debug, Clone, Default, PartialEq, Eq` with `pub tasks: BTreeMap<String, TaskUsage>`.
- On-disk `UsageFile { schema: u32, #[serde(default)] tasks: BTreeMap<String, TaskUsage> }`.
- `UsageStore::path` = `self.base.join(format!("usage-{}.json", project_key(root)))`.
- `load` reads path, parses `UsageFile`, returns `Usage { tasks: file.tasks }` only when `schema == 1`; any error or schema mismatch returns `Usage::default()`.
- `store` mirrors `Cache::store_with_warning`: create parent dirs, write `serde_json::to_vec(&UsageFile { schema: 1, tasks: usage.tasks.clone() })` to `tempfile::NamedTempFile::new_in(parent)`, then persist to path.
- `record`: get/create default entry, `entry.run_count += 1`, `entry.last_run = now`.
- `toggle_pin`: get/create default entry; flip `pinned`; if now `!pinned && run_count == 0`, remove the entry.
- `retain_paths`: remove keys not present in `tasks.tasks` by path; return whether map length changed.
- `unix_now()`: `SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)`.
- Declare `mod usage;` in `src/main.rs`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test usage::tests cache::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/usage.rs src/cache.rs src/main.rs
git commit -S -m "feat: persist per-project task usage"
git verify-commit HEAD
```

---

### Task 2: App usage lifecycle, pin action, and main wiring

**Files:**
- Modify: `src/app.rs`, `src/input.rs`, `src/main.rs`
- Test: inline tests in `src/app.rs`, `src/input.rs`

**Interfaces:**
- Consumes: Task 1 `Usage`, `UsageStore`, `usage::unix_now`.
- Produces on `App`:
  - `pub usage: Usage`
  - `pub fn attach_usage_store(&mut self, store: UsageStore)`
  - `pub fn load_usage(&mut self, root: &Path)`
  - `pub fn record_task_run(&mut self, path: &str, now: u64)`
  - private `fn save_usage(&self)`, `fn prune_usage(&mut self)`, `fn toggle_selected_pin(&mut self)`
- `Action::TogglePin` in `src/input.rs`, mapped from `p` in `InputMode::Normal` only.

- [ ] **Step 1: Write failing tests**

Add in `src/app.rs` tests. Add these imports to the test module before the helper:

```rust
use crate::gradle::project::EntryPoint;
use crate::usage::{Usage, UsageStore};
use tempfile::TempDir;

fn app_with_usage(dir: &TempDir) -> (App, std::path::PathBuf, std::path::PathBuf) {
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let cache_dir = dir.path().join("cache");
    let mut app = app();
    app.project = Some(Project {
        root: root.clone(),
        entry: EntryPoint::Wrapper(root.join("gradlew")),
    });
    app.attach_usage_store(UsageStore::new(cache_dir.clone()));
    app.load_usage(&root);
    (app, root, cache_dir)
}

#[test]
fn spawned_run_records_usage_and_saves() {
    let dir = TempDir::new().unwrap();
    let (mut app, root, cache_dir) = app_with_usage(&dir);
    app.run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec![] });
    app.handle_runner_msg(RunnerMsg::Spawned { command: "./gradlew :app:test".into() });
    let entry = app.usage.entry(":app:test").expect("recorded");
    assert_eq!(entry.run_count, 1);
    assert!(entry.last_run > 0);
    let saved = UsageStore::new(cache_dir).load(&root);
    assert_eq!(saved.entry(":app:test").unwrap().run_count, 1);
}

#[test]
fn failed_start_does_not_record_usage() {
    let mut app = app();
    app.run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec![] });
    app.handle_runner_msg(RunnerMsg::FailedToStart("boom".into()));
    assert!(app.usage.entry(":app:test").is_none());
}

#[test]
fn toggle_pin_action_updates_usage_and_persists() {
    let dir = TempDir::new().unwrap();
    let (mut app, root, cache_dir) = app_with_usage(&dir);
    app.selected = 1; // :app:test in TASKS
    app.apply(Action::TogglePin);
    assert!(app.usage.is_pinned(":app:test"));
    assert!(UsageStore::new(cache_dir.clone()).load(&root).is_pinned(":app:test"));
    app.apply(Action::TogglePin);
    assert!(app.usage.entry(":app:test").is_none());
}

#[test]
fn discovery_prunes_stale_usage_paths_and_saves() {
    let dir = TempDir::new().unwrap();
    let (mut app, root, cache_dir) = app_with_usage(&dir);
    app.usage.record(":app:test", 10);
    app.usage.record(":gone", 20);
    app.handle_discovery(Ok(DiscoveryOutput {
        list: TaskList::from_json(TASKS.as_bytes()).unwrap(),
        warning: None,
    }));
    assert!(app.usage.entry(":app:test").is_some());
    assert!(app.usage.entry(":gone").is_none());
    assert!(UsageStore::new(cache_dir).load(&root).entry(":gone").is_none());
}

#[test]
fn load_usage_hydrates_from_store() {
    let dir = TempDir::new().unwrap();
    let (mut app, root, cache_dir) = app_with_usage(&dir);
    let mut seeded = Usage::default();
    seeded.record(":app:test", 123);
    UsageStore::new(cache_dir).store(&root, &seeded).unwrap();
    app.load_usage(&root);
    assert_eq!(app.usage.entry(":app:test").unwrap().last_run, 123);
}
```

Add in `src/input.rs` tests:

```rust
#[test]
fn p_maps_to_toggle_pin_only_in_normal_mode() {
    assert_eq!(
        map_key(key(KeyCode::Char('p')), InputMode::Normal),
        Some(Action::TogglePin)
    );
    assert_eq!(
        map_key(key(KeyCode::Char('p')), InputMode::Filter),
        Some(Action::FilterChar('p'))
    );
    assert_eq!(
        map_key(key(KeyCode::Char('p')), InputMode::Args),
        Some(Action::FilterChar('p'))
    );
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test app::tests::spawned_run_records_usage input::tests::p_maps`
Expected: FAIL — missing fields/actions/methods.

- [ ] **Step 3: Implement App usage state and wiring**

In `src/app.rs`:
- Add fields `pub usage: Usage` and `usage_store: Option<UsageStore>`; initialize `Usage::default()` / `None` in `App::new()`.
- `attach_usage_store`: set `self.usage_store = Some(store)`.
- `load_usage(root)`: if store present load `store.load(root)` else default; set `self.usage`; call `self.invalidate_filter()`.
- `save_usage`: if both store and project are `Some`, call `let _ = store.store(&project.root, &self.usage);` ignoring errors.
- `record_task_run(path, now)`: call `self.usage.record(path, now)`, `self.save_usage()`, `self.invalidate_filter()`.
- `toggle_selected_pin`: get `selected_path()`; if `Some(path)`, `self.usage.toggle_pin(&path)`, `self.save_usage()`, `self.invalidate_filter()`.
- `prune_usage`: `let changed = self.usage.retain_paths(&self.tasks);` if changed: save and invalidate.
- Add `Action::TogglePin` handling in `apply`: call `self.toggle_selected_pin()`; it is a no-op when no task is selected.
- In `handle_runner_msg` `Spawned`: clone `self.run.as_ref().map(|run| run.task_path.clone())`; if Some call `self.record_task_run(&path, crate::usage::unix_now())` before setting command.
- In `handle_discovery` `Ok` branch: after replacing/sorting/invalidating tasks and before restoring selection, call `self.prune_usage()`.
- In `src/input.rs`: add `TogglePin` to `Action`; map `KeyCode::Char('p') => Some(Action::TogglePin)` in `InputMode::Normal`.

In `src/main.rs`:
- Add `use crate::usage::UsageStore;`.
- In `run_tui`, create `let usage_store = UsageStore::new(cache.base().to_path_buf());` before `Discovery::new(cache)` moves the cache.
- Attach it to `app`; if `project` is `Ok(found)`, call `app.load_usage(&found.root)`.
- On refresh success (`find_project` returning `Ok(found)`), if the resolved root differs from the previous project root (or there was none), call `app.load_usage(&found.root)` after setting `app.project`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test app::tests input::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/app.rs src/input.rs src/main.rs
git commit -S -m "feat: track usage and pin state in app"
git verify-commit HEAD
```

---

### Task 3: Pinned/Recent display ordering, section UI, and docs

**Files:**
- Modify: `src/app.rs`, `src/ui/tasks.rs`, `src/ui/help.rs`, `README.md`, `CONTRIBUTING.md`
- Test: inline tests in `src/app.rs`, `src/ui/tasks.rs`, `src/ui/mod.rs`

**Interfaces:**
- Consumes: Task 2 `App::usage`, `App::invalidate_filter`.
- Produces:
  - `pub const RECENT_LIMIT: usize = 5`
  - `App::display_rows(&self) -> Vec<(String, &Task)>` returning `(section_label, task)` pairs in display order.
  - `App::filtered(&self) -> Vec<&Task>` returns tasks in the same display order (existing callers/tests keep working).
  - `ui::tasks::visible_rows<'a>(entries: &[(String, &'a Task)], selected: usize, height: usize) -> (Vec<TaskRow<'a>>, usize)`.

- [ ] **Step 1: Write failing ordering/UI tests**

Add in `src/app.rs` tests:

```rust
#[test]
fn pinned_and_recent_sections_promote_without_duplicates_and_cap_recent() {
    let mut app = app();
    app.tasks = TaskList::from_json(
        br#"{"schema":1,"root":"/p","tasks":[
          {"projectPath":":","name":"a","path":":a","group":"build","description":null,"internal":false},
          {"projectPath":":","name":"b","path":":b","group":"build","description":null,"internal":false},
          {"projectPath":":","name":"c","path":":c","group":"build","description":null,"internal":false},
          {"projectPath":":","name":"d","path":":d","group":"build","description":null,"internal":false},
          {"projectPath":":","name":"e","path":":e","group":"build","description":null,"internal":false},
          {"projectPath":":","name":"f","path":":f","group":"build","description":null,"internal":false},
          {"projectPath":":","name":"g","path":":g","group":"build","description":null,"internal":false}]}"#,
    )
    .unwrap();
    app.tasks.sorted();
    app.usage.toggle_pin(":c");
    for (path, ts) in [(":a", 10), (":g", 70), (":b", 60), (":d", 50), (":e", 40), (":f", 30)] {
        app.usage.record(path, ts);
    }
    app.invalidate_filter();
    let rows = app.display_rows();
    let labels: Vec<&str> = rows.iter().map(|(label, _)| label.as_str()).collect();
    let paths: Vec<&str> = rows.iter().map(|(_, task)| task.path.as_str()).collect();
    assert_eq!(labels, vec!["Pinned", "Recent", "Recent", "Recent", "Recent", "Recent", "build"]);
    assert_eq!(paths, vec![":c", ":g", ":b", ":d", ":e", ":f", ":a"]);
    assert_eq!(paths.len(), 7);
    assert_eq!(
        paths.iter().collect::<std::collections::HashSet<_>>().len(),
        7
    );
}

#[test]
fn zero_last_run_record_is_not_recent() {
    let mut app = app();
    app.usage.record(":assemble", 0);
    app.invalidate_filter();
    assert_eq!(app.display_rows()[0].0, "build");
}

#[test]
fn recent_ties_keep_normal_task_order() {
    let mut app = app();
    app.usage.record(":assemble", 50);
    app.usage.record(":app:test", 50);
    app.invalidate_filter();
    let rows = app.display_rows();
    assert_eq!(rows[0].0, "Recent");
    assert_eq!(rows[0].1.path, ":assemble");
    assert_eq!(rows[1].0, "Recent");
    assert_eq!(rows[1].1.path, ":app:test");
}

#[test]
fn filter_query_suppresses_promoted_sections() {
    let mut app = app();
    app.selected = 1; // :app:test
    app.usage.toggle_pin(":app:test");
    app.invalidate_filter();
    app.filter = ":app:test".into();
    app.invalidate_filter();
    let rows = app.display_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "verification");
}

#[test]
fn pinned_internal_task_obeys_internal_toggle() {
    let mut app = app();
    app.tasks = TaskList::from_json(
        br#"{"schema":1,"root":"/p","tasks":[
          {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false},
          {"projectPath":":app","name":"help","path":":app:help","group":null,"description":null,"internal":true}]}"#,
    )
    .unwrap();
    app.tasks.sorted();
    app.usage.toggle_pin(":app:help");
    app.invalidate_filter();
    assert!(app.display_rows().iter().all(|(_, task)| task.path != ":app:help"));
    app.apply(Action::ToggleInternal);
    let rows = app.display_rows();
    assert_eq!(rows[0].0, "Pinned");
    assert_eq!(rows[0].1.path, ":app:help");
    assert_eq!(
        rows.iter().filter(|(_, task)| task.path == ":app:help").count(),
        1
    );
}

#[test]
fn pin_toggle_preserves_selection_path_across_reorder() {
    let mut app = app();
    app.selected = 1; // :app:test
    app.apply(Action::TogglePin);
    assert_eq!(app.filtered()[app.selected].path, ":app:test");
}

#[test]
fn recording_a_run_preserves_selected_path_across_reorder() {
    let mut app = app();
    app.selected = 1; // :app:test
    app.record_task_run(":assemble", 10);
    assert_eq!(app.filtered()[app.selected].path, ":app:test");
}
```

Add in `src/ui/tasks.rs` tests:

```rust
#[test]
fn renders_pinned_and_recent_sections_and_counts_tasks_once() {
    let mut a = app();
    a.usage.toggle_pin(":app:notes");
    a.usage.record(":app:assembleDebug", 10);
    let text = render(&a, 100, 20);
    assert!(text.contains("Pinned"), "got:\n{text}");
    assert!(text.contains("Recent"), "got:\n{text}");
    assert_eq!(text.matches(":app:notes").count(), 1, "got:\n{text}");
    assert_eq!(text.matches(":app:assembleDebug").count(), 1, "got:\n{text}");
    assert!(text.contains("3 of 4 tasks"), "got:\n{text}");
}
```

Update the existing `visible_rows_are_bounded_and_keep_the_selection` test to build `(String, &Task)` entries, e.g. map tasks to `("build".to_string(), task)`.

Add in `src/ui/mod.rs` help test:

```rust
assert!(text.contains("pin"), "got:\n{text}");
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test app::tests::pinned_and_recent app::tests::filter_query_suppresses tasks::tests::renders_pinned_and_recent`
Expected: FAIL — display rows/sections not implemented.

- [ ] **Step 3: Implement display rows, selection preservation, and UI labels**

In `src/app.rs`:
- Add `pub const RECENT_LIMIT: usize = 5;`.
- Replace `FilterCache { indices: Vec<usize> }` with cached rows holding `index: usize` and `section: String` (e.g. `struct ViewRow { index: usize, section: String }`). Keep `query`, `show_internal`, `tasks_len` freshness checks; every usage mutation and discovery already calls `invalidate_filter`, so usage changes rebuild rows.
- Build rows in one helper used by `filtered()` / `display_rows()`:
  - If `self.filter.trim().is_empty()`:
    - `visible`: task indices in current `TaskList` order where `show_internal || !internal`.
    - `pinned`: visible indices with `self.usage.is_pinned(&task.path)`, label `"Pinned"`.
    - `recent`: visible non-pinned indices with entry `run_count > 0 && last_run > 0`; sort by `last_run` descending, ties by original index; `take(RECENT_LIMIT)`; label `"Recent"`.
    - `rest`: remaining visible indices in original order; label `task.group_label().to_string()`.
    - Concatenate pinned, recent, rest.
  - Else: use existing `self.tasks.filter_indices(&self.filter)` filtered by `show_internal || !internal`; each row label `task.group_label().to_string()`.
- `filtered()` returns `cache.rows.iter().map(|row| &self.tasks.tasks[row.index]).collect()`; `display_rows()` returns `(row.section.clone(), &self.tasks.tasks[row.index])`.
- Add private `fn restore_selection(&mut self, path: Option<&str>)`: set `selected` to the position in `filtered()` matching `path`, else `0` (clamped).
- Call `restore_selection`:
  - `toggle_selected_pin`: capture `let previous = self.selected_path();` before mutate/save/invalidate, then `restore_selection(previous.as_deref())`.
  - `record_task_run`: capture previous before mutate/save/invalidate, then restore.
  - `handle_discovery` `Ok`: use `restore_selection(previous.as_deref())` in place of the existing inline position lookup.
- `prune_usage` called inside `handle_discovery` may reorder rows; `handle_discovery` restores selection by previous path afterward.

In `src/ui/tasks.rs`:
- Change `visible_rows` to take `entries: &[(String, &'a Task)]`; use `entries[index].0` as the label instead of `task.group_label()`. Keep header emission once per consecutive label change, total/selected-row calculation, and height slicing unchanged.
- In `draw`, call `let entries = app.display_rows();` and pass `&entries` to `visible_rows`; use `entries` for counting (`entries.len()`, `app.tasks.tasks.len()`).
- Update the existing `visible_rows` test input to `("build".to_string(), task)` pairs.

In `src/ui/help.rs`:
- Extend `KEYS` to 15 entries and add `("p", "pin or unpin selected task")`.

In `README.md`:
- Add key row: `| \`p\` | pin or unpin the selected task |`.
- In "What it does to your project", mention `usage-<hash>.json` in the cache directory stores pinned/recent tasks per project; no project tree writes.

In `CONTRIBUTING.md`:
- Add `src/usage.rs` row to the project layout table: per-project pinned/recent task usage.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test app::tests tasks::tests ui::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/app.rs src/ui/tasks.rs src/ui/help.rs src/ui/mod.rs README.md CONTRIBUTING.md
git commit -S -m "feat: show pinned and recent task sections"
git verify-commit HEAD
```

---

### Task 4: Build insight parser and plain ANSI text helper

**Files:**
- Create: `src/insight.rs`
- Modify: `src/ui/ansi.rs`, `src/main.rs` (`mod insight;`)
- Test: inline tests in `src/insight.rs`, `src/ui/ansi.rs`

**Interfaces:**
- Produces:
  - `ui::ansi::plain_text(bytes: &[u8]) -> String`
  - `BuildResult { Success, Failed }`
  - `BuildInsight { pub current_task: Option<String>, pub tasks_seen: usize, pub failed_task: Option<String>, pub failure_summary: Option<String>, pub result: Option<BuildResult> }` with `BuildInsight::observe(&mut self, line: &[u8])`
  - Private `expecting_summary: bool` state on `BuildInsight`.

- [ ] **Step 1: Write failing parser/helper tests**

Add to `src/ui/ansi.rs` tests:

```rust
#[test]
fn plain_text_strips_sgr_and_osc_sequences() {
    assert_eq!(
        super::plain_text(b"\x1b[31mred\x1b[0m \x1b]0;title\x07plain"),
        "red plain"
    );
}
```

Add to `src/insight.rs` (`#[cfg(test)] mod tests`):

```rust
use super::*;

fn observe_lines(insight: &mut BuildInsight, lines: &[&str]) {
    for line in lines {
        insight.observe(line.as_bytes());
    }
}

#[test]
fn counts_tasks_and_tracks_current_task() {
    let mut insight = BuildInsight::default();
    observe_lines(
        &mut insight,
        &["> Task :app:preBuild UP-TO-DATE", "> Task :app:compileDebugKotlin"],
    );
    assert_eq!(insight.tasks_seen, 2);
    assert_eq!(insight.current_task.as_deref(), Some(":app:compileDebugKotlin"));
    assert_eq!(insight.failed_task, None);
}

#[test]
fn marks_failed_task_and_captures_summary_and_result() {
    let mut insight = BuildInsight::default();
    observe_lines(
        &mut insight,
        &[
            "> Task :app:test FAILED",
            "FAILURE: Build failed with an exception.",
            "",
            "* What went wrong:",
            "",
            "Execution failed for task ':app:test'.",
            "BUILD FAILED in 2s",
        ],
    );
    assert_eq!(insight.tasks_seen, 1);
    assert_eq!(insight.failed_task.as_deref(), Some(":app:test"));
    assert_eq!(
        insight.failure_summary.as_deref(),
        Some("Execution failed for task ':app:test'.")
    );
    assert_eq!(insight.result, Some(BuildResult::Failed));
}

#[test]
fn failure_summary_and_execution_failed_extract_task_without_task_line() {
    let mut insight = BuildInsight::default();
    observe_lines(
        &mut insight,
        &[
            "* What went wrong:",
            "Execution failed for task ':app:missing'.",
        ],
    );
    assert_eq!(insight.failed_task.as_deref(), Some(":app:missing"));
    assert_eq!(
        insight.failure_summary.as_deref(),
        Some("Execution failed for task ':app:missing'.")
    );
}

#[test]
fn strips_ansi_from_progress_and_failure_lines() {
    let mut insight = BuildInsight::default();
    insight.observe(b"\x1b[1m> Task \x1b[0m:app:test \x1b[31mFAILED\x1b[0m");
    insight.observe(b"\x1b[31mBUILD FAILED\x1b[0m in 1s");
    assert_eq!(insight.tasks_seen, 1);
    assert_eq!(insight.failed_task.as_deref(), Some(":app:test"));
    assert_eq!(insight.result, Some(BuildResult::Failed));
}

#[test]
fn truncates_long_summary_to_200_chars() {
    let long = "x".repeat(250);
    let mut insight = BuildInsight::default();
    insight.observe(b"* What went wrong:");
    insight.observe(long.as_bytes());
    let summary = insight.failure_summary.unwrap();
    assert_eq!(summary.chars().count(), 200);
    assert!(summary.ends_with('…'));
    assert!(summary.chars().take(199).all(|c| c == 'x'));
}

#[test]
fn detects_success_and_ignores_malformed_input() {
    let mut insight = BuildInsight::default();
    insight.observe(b"BUILD SUCCESSFUL in 3s");
    assert_eq!(insight.result, Some(BuildResult::Success));
    let mut other = BuildInsight::default();
    other.observe(b"\xff\xfe");
    other.observe(b"");
    other.observe(b"> Task ");
    other.observe(b"unrelated line");
    assert_eq!(other.tasks_seen, 0);
    assert_eq!(other.failed_task, None);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test insight::tests ansi::tests::plain_text`
Expected: FAIL — module/helper/types missing.

- [ ] **Step 3: Implement plain text helper and parser**

In `src/ui/ansi.rs`:
- Add `pub fn plain_text(bytes: &[u8]) -> String` implemented by concatenating span content from `parse(bytes)` (`.into_iter().map(|span| span.content.into_owned()).collect()`).

In `src/insight.rs`:
- Define `BuildResult`, `BuildInsight` (derive as in spec, including private `expecting_summary: bool`).
- `observe(&mut self, line: &[u8])`:
  1. `let text = crate::ui::ansi::plain_text(line); let trimmed = text.trim();`
  2. Return if empty.
  3. If `trimmed == "* What went wrong:"`: set `expecting_summary = true`; return.
  4. If `expecting_summary`: clear flag; if `failure_summary.is_none()`, set `Some(cap_summary(trimmed))`. Continue processing the same line for task/result rules.
  5. If `trimmed.strip_prefix("> Task ")` yields `rest`: split whitespace; if the first token is `Some(path)`, increment `tasks_seen`, set `current_task = Some(path.to_string())`, and if the next token is `FAILED`, set `failed_task = Some(path.to_string())`; return even when no token exists.
  6. If `trimmed.strip_prefix("Execution failed for task '")` yields `rest` and `failed_task.is_none()`: if `rest.find('\'')` is `Some(end)`, set `failed_task = Some(rest[..end].to_string())`.
  7. If `trimmed.starts_with("BUILD SUCCESSFUL")` set `result = Some(BuildResult::Success)`; else if `trimmed.starts_with("BUILD FAILED")` set `Some(BuildResult::Failed)`.
- `cap_summary(text)`: if `text.chars().count() <= 200`, return `text.to_string()`; else first 199 chars + `…`.
- Declare `mod insight;` in `src/main.rs`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test insight::tests ansi::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/insight.rs src/ui/ansi.rs src/main.rs
git commit -S -m "feat: parse build progress and failure insight"
git verify-commit HEAD
```

---

### Task 5: App insight and duration tracking

**Files:**
- Modify: `src/app.rs`
- Test: inline tests in `src/app.rs`

**Interfaces:**
- Consumes: Task 4 `BuildInsight`.
- Produces on `App`:
  - `pub insight: BuildInsight`
  - `pub duration: Option<std::time::Duration>`

- [ ] **Step 1: Write failing tests**

Add in `src/app.rs` tests:

```rust
#[test]
fn new_run_resets_insight_and_duration() {
    let mut app = app();
    app.insight.failed_task = Some(":old".into());
    app.duration = Some(std::time::Duration::from_secs(9));
    app.apply(Action::RunSelected);
    assert_eq!(app.insight, crate::insight::BuildInsight::default());
    assert!(app.duration.is_none());
}

#[test]
fn log_messages_update_insight_and_keep_log_bytes() {
    let mut app = app();
    let bytes = b"\x1b[31m> Task :app:test FAILED\x1b[0m".to_vec();
    app.handle_runner_msg(RunnerMsg::Log(LogLine {
        stream: LogStream::Stdout,
        bytes: bytes.clone(),
        replace: false,
    }));
    assert_eq!(app.insight.failed_task.as_deref(), Some(":app:test"));
    assert_eq!(app.log.visible(1)[0], bytes.as_slice());
}

#[test]
fn finished_run_stores_duration_and_keeps_failure_insight() {
    let mut app = app();
    app.state = State::Running;
    app.started = Some(std::time::Instant::now());
    app.run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec![] });
    app.handle_runner_msg(RunnerMsg::Log(LogLine {
        stream: LogStream::Stdout,
        bytes: b"> Task :app:test FAILED".to_vec(),
        replace: false,
    }));
    app.handle_runner_msg(RunnerMsg::Finished(ExitInfo {
        code: Some(1),
        signal: None,
        cancelled: false,
        killed: false,
    }));
    assert!(app.duration.is_some());
    assert_eq!(app.insight.failed_task.as_deref(), Some(":app:test"));
    assert!(matches!(app.state, State::Browsing));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test app::tests::new_run_resets_insight app::tests::log_messages_update_insight`
Expected: FAIL — missing fields.

- [ ] **Step 3: Implement App fields and event updates**

In `src/app.rs`:
- Add `pub insight: BuildInsight` and `pub duration: Option<Duration>`; initialize default / `None` in `App::new()`.
- In `start_run`: reset `self.insight = BuildInsight::default(); self.duration = None;` before setting state `Running`.
- In `handle_runner_msg`:
  - `RunnerMsg::Log(line)`: call `self.insight.observe(&line.bytes);` before `self.log.push_line(line.bytes, line.replace);`.
  - `RunnerMsg::Finished(exit)`: set `self.duration = self.started.map(|started| started.elapsed());` before the existing state/run updates.
  - `FailedToStart`: keep the reset insight/duration from `start_run`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test app::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/app.rs
git commit -S -m "feat: track build insight and duration in app"
git verify-commit HEAD
```

---

### Task 6: UI progress/failure/duration, docs, and full verification

**Files:**
- Modify: `src/ui/log.rs`, `src/ui/status.rs`, `README.md`, `CONTRIBUTING.md`
- Test: inline tests in `src/ui/log.rs`, `src/ui/status.rs`

**Interfaces:**
- Consumes: Task 5 `App::insight`, `App::duration`, `App::exit`, `App::state`.
- Produces:
  - Output title progress/failure formatting in `src/ui/log.rs`.
  - `format_duration(duration: Duration) -> String` in `src/ui/status.rs` (`0s`, `4s`, `1m 05s`).

- [ ] **Step 1: Write failing UI tests**

Add in `src/ui/log.rs` tests:

```rust
#[test]
fn running_title_shows_task_count_and_current_task() {
    let mut app = App::new();
    app.state = crate::app::State::Running;
    app.insight.tasks_seen = 3;
    app.insight.current_task = Some(":app:compileDebugKotlin".into());
    let text = render(&app, 80, 10);
    assert!(text.contains("3 tasks"), "got:\n{text}");
    assert!(text.contains(":app:compileDebugKotlin"), "got:\n{text}");
}

#[test]
fn failure_title_shows_failed_task_and_summary() {
    let mut app = App::new();
    app.state = crate::app::State::Browsing;
    app.exit = Some(crate::model::ExitInfo {
        code: Some(1),
        signal: None,
        cancelled: false,
        killed: false,
    });
    app.insight.failed_task = Some(":app:test".into());
    app.insight.failure_summary = Some("Execution failed for task ':app:test'.".into());
    let text = render(&app, 100, 10);
    assert!(text.contains("FAILED"), "got:\n{text}");
    assert!(text.contains(":app:test"), "got:\n{text}");
    assert!(text.contains("Execution failed for task"), "got:\n{text}");
}

#[test]
fn cancelled_run_does_not_show_failure_suffix() {
    let mut app = App::new();
    app.exit = Some(crate::model::ExitInfo {
        code: Some(130),
        signal: None,
        cancelled: true,
        killed: false,
    });
    app.insight.failed_task = Some(":app:test".into());
    let text = render(&app, 80, 10);
    assert!(!text.contains("FAILED"), "got:\n{text}");
}

#[test]
fn successful_run_keeps_normal_title() {
    let mut app = App::new();
    app.exit = Some(crate::model::ExitInfo {
        code: Some(0),
        signal: None,
        cancelled: false,
        killed: false,
    });
    app.insight.failure_summary = Some("stale".into());
    let text = render(&app, 80, 10);
    assert!(!text.contains("FAILED"), "got:\n{text}");
    assert!(!text.contains("stale"), "got:\n{text}");
}

#[test]
fn long_failure_title_does_not_panic_on_tiny_frame() {
    let mut app = App::new();
    app.exit = Some(crate::model::ExitInfo {
        code: Some(1),
        signal: None,
        cancelled: false,
        killed: false,
    });
    app.insight.failed_task = Some(":app:test".into());
    app.insight.failure_summary = Some("x".repeat(300));
    let text = render(&app, 20, 5);
    assert!(!text.is_empty());
}
```

Add in `src/ui/status.rs` tests:

```rust
#[test]
fn formats_duration_in_seconds_and_minutes() {
    assert_eq!(super::format_duration(std::time::Duration::from_millis(500)), "0s");
    assert_eq!(super::format_duration(std::time::Duration::from_secs(0)), "0s");
    assert_eq!(super::format_duration(std::time::Duration::from_secs(59)), "59s");
    assert_eq!(super::format_duration(std::time::Duration::from_secs(65)), "1m 05s");
}

#[test]
fn shows_duration_with_exit_and_cancel_labels() {
    let mut a = app();
    a.exit = Some(ExitInfo {
        code: Some(0),
        signal: None,
        cancelled: false,
        killed: false,
    });
    a.duration = Some(std::time::Duration::from_secs(4));
    let text = render(&a, 80, 3);
    assert!(text.contains("exit 0 in 4s"), "got:\n{text}");
    let mut b = app();
    b.exit = Some(ExitInfo {
        code: Some(130),
        signal: None,
        cancelled: true,
        killed: false,
    });
    b.duration = Some(std::time::Duration::from_secs(2));
    let text = render(&b, 80, 3);
    assert!(text.contains("cancelled in 2s"), "got:\n{text}");
    let mut c = app();
    c.exit = Some(ExitInfo {
        code: None,
        signal: Some(9),
        cancelled: false,
        killed: false,
    });
    c.duration = Some(std::time::Duration::from_secs(1));
    let text = render(&c, 80, 3);
    assert!(text.contains("killed by signal 9 in 1s"), "got:\n{text}");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test log::tests::running_title log::tests::failure_title status::tests::formats_duration status::tests::shows_duration`
Expected: FAIL — insight/duration not rendered.

- [ ] **Step 3: Implement output title and status duration**

In `src/ui/log.rs`:
- Build the existing indicator string (`follow on` / `N lines back`), then:
  - If `matches!(app.state, State::Running | State::Cancelling)`: append `format!(" · {} tasks", app.insight.tasks_seen)`, then if `current_task` is `Some(task)` append `format!(" · {task}")`.
  - Else if failure condition: `let failed = app.exit.is_some_and(|exit| !exit.cancelled && (exit.code.is_some_and(|code| code != 0) || exit.signal.is_some()));` when true append `" · FAILED"`, then `format!(" {task}")` if `failed_task`, then `format!(" — {summary}")` if `failure_summary`.
- Build `let mut title = format!("Output — {indicator}");`, append the progress/failure suffix above to `title`, and use `Block::bordered().title(format!(" {title} "))`. Baseline text must stay identical (` Output — follow on `) when no progress/failure suffix applies.

In `src/ui/status.rs`:
- Add `use std::time::Duration;` and `fn format_duration(duration: Duration) -> String`: `secs = duration.as_secs()`; if `secs < 60` -> `format!("{secs}s")`; else `format!("{}m {:02}s", secs / 60, secs % 60)`.
- For each exit/cancel label branch, build the existing label text and append `format!(" in {}", format_duration(d))` when `app.duration` is `Some(d)`:
  - cancelled: `"  cancelled (killed)"` or `"  cancelled"`.
  - code: `"  exit {code}"`.
  - signal: `"  killed by signal {signal}"`.
- Keep existing colors and substring behavior.

In `README.md`:
- Add a sentence under Usage describing live progress in the output title, failure task/summary after failed builds, and duration in exit status.

In `CONTRIBUTING.md`:
- Add `src/insight.rs` row to the project layout table: Gradle output progress/failure parser.

- [ ] **Step 4: Run targeted tests**

Run: `cargo test log::tests status::tests ui::tests app::tests`
Expected: PASS.

- [ ] **Step 5: Run full verification**

Run:
```bash
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```
Expected: all pass, no warnings.

- [ ] **Step 6: Commit**

```bash
git add src/ui/log.rs src/ui/status.rs README.md CONTRIBUTING.md
git commit -S -m "feat: show build insight in output and status"
git verify-commit HEAD
```
