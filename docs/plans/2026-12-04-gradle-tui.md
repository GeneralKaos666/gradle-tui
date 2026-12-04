# gradle-tui Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a Rust TUI that lists every task of any Gradle project and runs them with live output, cancellation, and free-form arguments.

**Architecture:** One binary crate. A blocking event loop drives a small state machine (`Booting → Discovering → Browsing → Running/Cancelling → Failed`). Gradle integration is a CLI wrapper: an embedded Groovy init script dumps task metadata as JSON to a temp file, results are cached under `~/.cache/gradle-tui/`, and runs are direct `exec` calls with a dedicated process group for cancellation. UI is ratatui + crossterm with separate pane modules.

**Tech Stack:** Rust 2024 edition, `ratatui` 0.30, `crossterm` 0.29, `serde`/`serde_json`, `anyhow`, `dirs` 7, `sha2` 0.10, `nix` 0.32 (`signal`), `unicode-width` 0.2, `tempfile` (dev).

**Spec:** `docs/specs/2026-12-04-gradle-tui-design.md`

## Global Constraints

- Rust edition 2024; builds with Rust 1.100.1 on Termux aarch64.
- No async runtime; threads plus `std::sync::mpsc` only.
- No writes into the target project. Temp files go under `$TMPDIR` (or `std::env::temp_dir()`); cache under `~/.cache/gradle-tui/`.
- Process spawns never go through a shell, except the documented `sh gradlew` fallback and test shims.
- Dependency list is closed: `ratatui`, `crossterm`, `serde`, `serde_json`, `anyhow`, `dirs`, `sha2`, `nix`, `unicode-width`; dev-only `tempfile`. Add nothing else without amending the spec.
- Every command, path, and error string used in tests must appear verbatim in the tests.
- Conventional Commits for every commit.
- No `unwrap()` in non-test code except on values the code just constructed (e.g. `Mutex` locks use `expect("poisoned")`).

## Review Focus

- **Gradle rich-console/chunked output**: `\r` progress writes, ANSI sequences, and lines split across pipe reads must not break the log or flood it — expect every byte preserved, lines rendered once.
- **Tiny or resized terminal**: at 40x10 and during live resize the TUI must not panic and must degrade by dropping columns.
- **Ctrl-C while a build runs**: must cancel the build and keep the TUI alive with the terminal restored, not kill the app.
- **Literal extra args**: quotes, globs (`*`, `?`), `$VAR`, and `-Pfoo=bar` must reach Gradle untouched, never shell-expanded.
- **Task classification**: an ungrouped task that has a description is not internal; the toggle must never hide it.

Each line's test is assigned in the task noted in brackets: log chunking [Task 9], tiny terminal [Task 11], Ctrl-C [Task 14], literal args [Task 6], classification [Task 1].

---

### Task 1: Crate scaffold, task model, JSON parse, ordering, filter

**Files:**
- Create: `Cargo.toml`, `src/main.rs`, `src/model.rs`
- Test: inline `#[cfg(test)] mod tests` in `src/model.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `model::Task { project_path, name, path, group, description, internal }`, `Task::display_name(&self) -> String`, `TaskList { schema: u32, root: String, gradle_version: Option<String>, tasks: Vec<Task> }`, `TaskList::from_json(&[u8]) -> anyhow::Result<TaskList>`, `TaskList::sorted(&mut self)`, `TaskList::groups(&self) -> Vec<(String, Vec<&Task>)>`, `TaskList::filter(&self, query: &str) -> Vec<&Task>`.

- [ ] **Step 1: Scaffold the crate**

Run:
```bash
cargo init --name gradle-tui --vcs none
cargo add ratatui crossterm anyhow dirs sha2 unicode-width
cargo add serde --features derive
cargo add serde_json nix --features nix/signal
cargo add --dev tempfile
```
Expected: `Cargo.toml` contains all dependencies; `cargo check` passes on the generated `main.rs`.

- [ ] **Step 2: Write the failing model tests**

In `src/model.rs`, add the types as stubs (fields only, `todo!()` bodies) and this test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = r#"{
      "schema": 1,
      "gradleVersion": "9.9.3",
      "root": "/tmp/proj",
      "tasks": [
        {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"Assembles the outputs","internal":false},
        {"projectPath":":app","name":"assembleDebug","path":":app:assembleDebug","group":"build","description":null,"internal":false},
        {"projectPath":":app","name":"notes","path":":app:notes","group":null,"description":"Prints notes","internal":false},
        {"projectPath":":app","name":"help","path":":app:help","group":null,"description":null,"internal":true}
      ]
    }"#;

    fn parsed() -> TaskList {
        let mut list = TaskList::from_json(DUMP.as_bytes()).expect("valid dump");
        list.sorted();
        list
    }

    #[test]
    fn parses_dump_json_with_nulls() {
        let list = parsed();
        assert_eq!(list.tasks.len(), 4);
        assert_eq!(list.gradle_version.as_deref(), Some("9.9.3"));
        let app = list.tasks.iter().find(|t| t.name == "assembleDebug").unwrap();
        assert_eq!(app.group.as_deref(), Some("build"));
        assert_eq!(app.description, None);
    }

    #[test]
    fn rejects_unknown_schema() {
        let bad = r#"{"schema": 99, "tasks": []}"#;
        assert!(TaskList::from_json(bad.as_bytes()).is_err());
    }

    #[test]
    fn root_task_display_name_is_bare() {
        let list = parsed();
        let root = list.tasks.iter().find(|t| t.name == "assemble").unwrap();
        assert_eq!(root.display_name(), "assemble");
    }

    #[test]
    fn subproject_task_display_name_is_path() {
        let list = parsed();
        let app = list.tasks.iter().find(|t| t.name == "assembleDebug").unwrap();
        assert_eq!(app.display_name(), ":app:assembleDebug");
    }

    #[test]
    fn sorts_groups_then_paths_then_internal() {
        let list = parsed();
        let names: Vec<&str> = list.tasks.iter().map(|t| t.name.as_str()).collect();
        // build group first (path order), then ungrouped "other", then internal.
        assert_eq!(names, vec!["assembleDebug", "assemble", "notes", "help"]);
    }

    #[test]
    fn ungrouped_described_task_is_not_internal() {
        let list = parsed();
        let notes = list.tasks.iter().find(|t| t.name == "notes").unwrap();
        assert!(!notes.internal);
        assert_eq!(notes.group, None);
        assert_eq!(notes.description.as_deref(), Some("Prints notes"));
    }

    #[test]
    fn groups_use_group_name_or_other() {
        let list = parsed();
        let labels: Vec<String> = list.groups().iter().map(|(g, _)| g.clone()).collect();
        assert_eq!(labels, vec!["build", "other", "other"]);
    }

    #[test]
    fn filter_is_case_insensitive_and_fuzzy() {
        let list = parsed();
        let hits: Vec<&str> = list.filter("adbg").iter().map(|t| t.name.as_str()).collect();
        assert_eq!(hits, vec!["assembleDebug"]);
        let none = list.filter("zzz");
        assert!(none.is_empty());
    }

    #[test]
    fn filter_matches_description() {
        let list = parsed();
        let hits: Vec<&str> = list.filter("assembles").iter().map(|t| t.name.as_str()).collect();
        assert_eq!(hits, vec!["assemble"]);
    }
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test model::tests`
Expected: FAIL with `not implemented` (or a compile error from the stub bodies), not a missing-module error.

- [ ] **Step 4: Implement the model**

`TaskList::from_json` uses `serde_json::from_slice` with `#[serde(rename_all = "camelCase")]` on the struct fields (`project_path` ↔ `projectPath`, `gradle_version` ↔ `gradleVersion`), then returns an error if `schema != 1`. `sorted()` sorts by key `(internal, group.clone().unwrap_or("~other"), path.clone())`. `groups()` walks the sorted tasks and starts a new bucket whenever the label (`group` or `"other"`) changes. `filter` accepts a task when every lowercase query character appears in order within `format!("{} {} {}", name, path, description)`, and preserves task order.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test model::tests`
Expected: 9 passed.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock src/main.rs src/model.rs
git commit -m "feat: add task model with JSON parsing and filtering"
```

---

### Task 2: Project root and entry point detection

**Files:**
- Create: `src/gradle/mod.rs`, `src/gradle/project.rs`
- Modify: `src/main.rs` (declare `mod gradle; mod model;`)
- Test: inline tests in `src/gradle/project.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `project::EntryPoint::{Wrapper(PathBuf), WrapperViaSh(PathBuf), OnPath(PathBuf)}` with `label(&self) -> String`, `program(&self) -> (OsString, Vec<OsString>)`; `project::Project { root: PathBuf, entry: EntryPoint }`; `project::find_root(&Path) -> Option<PathBuf>`; `project::find_entry(&Path, Option<&OsStr>) -> Option<EntryPoint>`; `project::find_project(&Path, Option<&OsStr>) -> anyhow::Result<Project>`.

`label()` is what the status bar shows: `./gradlew` for `Wrapper`, `sh ./gradlew` for `WrapperViaSh`, and the absolute program path for `OnPath`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn finds_root_from_nested_dir() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(root.join("app/src/main")).unwrap();
        fs::write(root.join("settings.gradle.kts"), "").unwrap();
        assert_eq!(find_root(&root.join("app/src/main")), Some(root));
    }

    #[test]
    fn find_root_returns_none_without_build_files() {
        let dir = TempDir::new().unwrap();
        assert_eq!(find_root(dir.path()), None);
    }

    #[test]
    fn picks_executable_wrapper() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("gradlew"), "#!/bin/sh\n").unwrap();
        chmod(&dir.path().join("gradlew"), 0o755);
        let entry = find_entry(dir.path(), None).unwrap();
        assert_eq!(entry, EntryPoint::Wrapper(dir.path().join("gradlew")));
        assert_eq!(entry.label(), "./gradlew");
    }

    #[test]
    fn non_executable_wrapper_runs_through_sh() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("gradlew"), "#!/bin/sh\n").unwrap();
        chmod(&dir.path().join("gradlew"), 0o644);
        let entry = find_entry(dir.path(), None).unwrap();
        assert_eq!(entry, EntryPoint::WrapperViaSh(dir.path().join("gradlew")));
        assert_eq!(entry.label(), "sh ./gradlew");
    }

    #[test]
    fn falls_back_to_gradle_on_path() {
        let dir = TempDir::new().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("gradle"), "#!/bin/sh\n").unwrap();
        chmod(&bin.join("gradle"), 0o755);
        let entry = find_entry(dir.path(), Some(bin.as_os_str())).unwrap();
        assert_eq!(entry, EntryPoint::OnPath(bin.join("gradle")));
        assert_eq!(entry.label(), bin.join("gradle").display().to_string());
    }

    #[test]
    fn returns_none_when_no_entry_exists() {
        let dir = TempDir::new().unwrap();
        assert_eq!(find_entry(dir.path(), Some(OsStr::new("/nonexistent"))), None);
    }

    #[test]
    fn find_project_reports_missing_build_file() {
        let dir = TempDir::new().unwrap();
        let err = find_project(dir.path(), Some(OsStr::new("/nonexistent"))).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("no settings.gradle"), "got: {msg}");
    }
}
```

The last assertion pins the message: it must start with `no settings.gradle, settings.gradle.kts, build.gradle, or build.gradle.kts found in` followed by the searched directory.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test gradle::project::tests`
Expected: FAIL — `find_root` / `find_entry` not implemented.

- [ ] **Step 3: Implement detection**

`find_root` walks `start` upward with `Path::parent`, returning the first directory containing any of the four build-file names. `find_entry` checks `<root>/gradlew`; executable means `mode & 0o111 != 0` via `PermissionsExt`. If not executable, return `WrapperViaSh`. If absent, split `path_env` on `:` and return the first `<dir>/gradle` that exists and is executable. `find_project` combines both and builds `anyhow::bail!` messages naming every checked path.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test gradle::project::tests`
Expected: 7 passed.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs src/gradle/mod.rs src/gradle/project.rs
git commit -m "feat: detect gradle project root and entry point"
```

---

### Task 3: Embedded init script and JSON discovery

**Files:**
- Create: `src/gradle/init.gradle`, `src/gradle/discovery.rs`
- Modify: `src/gradle/mod.rs`
- Test: inline tests in `src/gradle/discovery.rs`

**Interfaces:**
- Consumes: `project::Project`, `project::EntryPoint`, `model::TaskList`.
- Produces: `discovery::INIT_SCRIPT: &str`, `discovery::dump_args(&Path, &Path) -> Vec<String>`, `discovery::build_dump_command(&Project, &Path, &Path) -> std::process::Command`, `discovery::parse_dump_json(&[u8]) -> anyhow::Result<TaskList>`, `discovery::run_dump(&Project) -> anyhow::Result<TaskList>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::project::EntryPoint;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn shim(dir: &TempDir, body: &str) -> EntryPoint {
        let path = dir.path().join("gradle");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        EntryPoint::OnPath(path)
    }

    #[test]
    fn dump_args_name_init_output_and_task() {
        let args = dump_args(Path::new("/tmp/init.gradle"), Path::new("/tmp/out.json"));
        assert!(args.contains(&"-I".to_string()));
        assert!(args.contains(&"/tmp/init.gradle".to_string()));
        assert!(args.contains(&"-PgradleTuiOut=/tmp/out.json".to_string()));
        assert!(args.contains(&"gradleTuiDump".to_string()));
        assert!(args.contains(&"--console=plain".to_string()));
        assert!(args.contains(&"--quiet".to_string()));
        assert!(args.contains(&"-Dorg.gradle.configureondemand=false".to_string()));
    }

    #[test]
    fn init_script_writes_json_and_never_prints() {
        assert!(INIT_SCRIPT.contains("gradleTuiDump"));
        assert!(INIT_SCRIPT.contains("gradleTuiOut"));
        assert!(!INIT_SCRIPT.contains("println"));
        assert!(!INIT_SCRIPT.contains("System.out"));
    }

    #[test]
    fn run_dump_reads_the_json_file_the_script_writes() {
        let dir = TempDir::new().unwrap();
        let entry = shim(
            &dir,
            r#"out=""
for a in "$@"; do
  case "$a" in -PgradleTuiOut=*) out="${a#-PgradleTuiOut=}" ;; esac
done
cat > "$out" <<'EOF'
{"schema":1,"gradleVersion":"9.9.3","root":"/proj","tasks":[
 {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"Builds","internal":false}]}
EOF"#,
        );
        let project = Project { root: dir.path().to_path_buf(), entry };
        let list = run_dump(&project).unwrap();
        assert_eq!(list.tasks.len(), 1);
        assert_eq!(list.tasks[0].name, "assemble");
        assert_eq!(list.gradle_version.as_deref(), Some("9.9.3"));
    }

    #[test]
    fn run_dump_fails_when_json_is_missing() {
        let dir = TempDir::new().unwrap();
        let entry = shim(&dir, "exit 0");
        let project = Project { root: dir.path().to_path_buf(), entry };
        assert!(run_dump(&project).is_err());
    }

    #[test]
    fn parse_dump_rejects_garbage() {
        assert!(parse_dump_json(b"not json").is_err());
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test gradle::discovery::tests`
Expected: FAIL — `dump_args` / `run_dump` missing.

- [ ] **Step 3: Implement discovery**

Write `src/gradle/init.gradle` exactly as the spec's script (Groovy, `JsonOutput`, `gradle.rootProject { root -> root.tasks.register('gradleTuiDump') { ... doLast { ... } } }`), writing to the `-PgradleTuiOut` path with `setText(json, 'UTF-8')`. `INIT_SCRIPT = include_str!("init.gradle")`.

`dump_args` returns, in order: `-I`, init path, `-PgradleTuiOut=<out>`, `gradleTuiDump`, `-Dorg.gradle.configureondemand=false`, `--quiet`, `--console=plain`. `build_dump_command` uses `entry.program()` and appends those args. `run_dump` writes the init script to a `tempfile::NamedTempFile`, creates a temp output path, runs the command with `output()` (stdin null), and then reads and parses the JSON file. On non-zero exit return `anyhow::bail!` containing the exit code and the last 20 lines of combined stdout/stderr.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test gradle::discovery::tests`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/gradle/init.gradle src/gradle/discovery.rs src/gradle/mod.rs
git commit -m "feat: discover gradle tasks through an embedded init script"
```

---

### Task 4: Text fallback parser

**Files:**
- Create: `tests/fixtures/tasks-gradle8.txt`, `tests/fixtures/tasks-gradle9.txt`
- Modify: `src/gradle/discovery.rs`
- Test: inline tests in `src/gradle/discovery.rs`

**Interfaces:**
- Produces: `discovery::parse_tasks_text(&str) -> TaskList`, `discovery::run_fallback(&Project) -> anyhow::Result<TaskList>`, `discovery::discover(&Project) -> anyhow::Result<DiscoveryOutput>` where `DiscoveryOutput { list: TaskList, warning: Option<String> }`.

- [ ] **Step 1: Create the fixtures**

`tests/fixtures/tasks-gradle8.txt`:
```
> Task :tasks

------------------------------------------------------------
Tasks runnable from root project 'demo'
------------------------------------------------------------

Build tasks
-----------
assemble - Assembles the outputs of this project.
build - Assembles and tests this project.

Other tasks
-----------
clean - Deletes the build directory.
:app:lint - Runs lint on the app.

To see all tasks and more detail, run gradle tasks --all
```

`tests/fixtures/tasks-gradle9.txt`:
```
> Task :tasks

------------------------------------------------------------
Tasks runnable from root project 'demo'
------------------------------------------------------------

Build tasks
-----------
assemble - Assembles the outputs of this project.

----- Project :app -----

app tasks
---------
:app:assembleDebug - Assembles the debug APK.

Other tasks
-----------
:app:internalThing
```

- [ ] **Step 2: Write the failing tests**

```rust
#[test]
fn parses_groups_descriptions_and_subprojects() {
    let text = include_str!("../../tests/fixtures/tasks-gradle9.txt");
    let mut list = parse_tasks_text(text);
    list.sorted();
    assert_eq!(list.tasks.len(), 3);
    let apk = list.tasks.iter().find(|t| t.name == "assembleDebug").unwrap();
    assert_eq!(apk.path, ":app:assembleDebug");
    assert_eq!(apk.group.as_deref(), Some("app"));
    assert_eq!(apk.description.as_deref(), Some("Assembles the debug APK."));
    assert!(!apk.internal);
}

#[test]
fn gradle8_output_parses() {
    let text = include_str!("../../tests/fixtures/tasks-gradle8.txt");
    let list = parse_tasks_text(text);
    let names: Vec<&str> = list.tasks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["assemble", "build", "clean", ":app:lint"]);
    let clean = list.tasks.iter().find(|t| t.name == "clean").unwrap();
    assert_eq!(clean.group.as_deref(), Some("Other"));
}

#[test]
fn undescribed_task_is_internal() {
    let text = include_str!("../../tests/fixtures/tasks-gradle9.txt");
    let list = parse_tasks_text(text);
    let thing = list.tasks.iter().find(|t| t.name == ":app:internalThing").unwrap();
    assert!(thing.internal);
}

#[test]
fn noise_lines_are_ignored() {
    let text = "> Task :tasks\n\nSome welcome banner\n";
    assert!(parse_tasks_text(text).tasks.is_empty());
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test gradle::discovery::tests::parses_groups`
Expected: FAIL — `parse_tasks_text` not implemented.

- [ ] **Step 4: Implement the parser and fallback**

Parser rules: track `current_group`. A line is a group header when the following line is non-empty and consists only of `-`; the group name is the header line with a trailing ` tasks` removed (`app tasks` → `app`, `Build tasks` → `Build`, `Other tasks` → `Other`). A `----- Project :app -----` line is ignored (task paths already carry `:app`). A task line matches `NAME - DESCRIPTION` where NAME has no spaces; leading `:` stays in the name. Path is `:` + name, or name itself when it starts with `:`. `project_path` is the prefix before the last `:` (or `:` for root). A task line with no ` - ` is recorded with `description: None, internal: true`, and the name keeps its leading `:`.

`run_fallback` runs `<entry> tasks --all --console=plain`, checks the exit status, and parses combined stdout+stderr. `discover` tries `run_dump`; on error it tries `run_fallback` and sets `warning` to the dump error string; if both fail it returns one error containing both messages.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test gradle::discovery::tests`
Expected: 9 passed.

- [ ] **Step 6: Commit**

```bash
git add src/gradle/discovery.rs tests/fixtures
git commit -m "feat: parse gradle tasks text output as a fallback"
```

---

### Task 5: Task cache

**Files:**
- Create: `src/cache.rs`
- Modify: `src/main.rs` (`mod cache;`)
- Test: inline tests in `src/cache.rs`

**Interfaces:**
- Consumes: `model::TaskList`, `gradle::project::EntryPoint`.
- Produces: `cache::Cache { base: PathBuf }` with `Cache::user() -> Cache`, `Cache::new(PathBuf) -> Cache`, `path(&self, &Path) -> PathBuf`, `load(&self, &Path, &EntryPoint) -> Option<TaskList>`, `store(&self, &Path, &EntryPoint, &TaskList) -> anyhow::Result<()>`, `clear(&self, &Path)`; `cache::fingerprint(&Path) -> Vec<(String, u64)>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::project::EntryPoint;
    use crate::model::TaskList;
    use std::fs;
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test cache::tests`
Expected: FAIL — `Cache` not implemented.

- [ ] **Step 3: Implement the cache**

`cache::fingerprint` returns `(relative_path, mtime_nanos)` for: `settings.gradle`, `settings.gradle.kts`, `build.gradle`, `build.gradle.kts`, `gradle.properties`, `gradle/libs.versions.toml`, `gradle/wrapper/gradle-wrapper.properties`, and `build.gradle`/`build.gradle.kts` in every direct child directory. Missing files contribute `0` so creation and deletion both invalidate. `path` = `base.join(format!("tasks-{}.json", hex(sha256(abs_root))))`.

The on-disk document is `{"schema":1,"entry":"<label>","fingerprint":[...],"list":{...}}`. `load` returns `None` for any io/parse/schema/entry/fingerprint mismatch. `store` creates parent dirs and writes atomically (write to `<path>.tmp`, then rename). `Cache::user()` uses `dirs::cache_dir()?.join("gradle-tui")`, falling back to `std::env::temp_dir().join("gradle-tui")`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test cache::tests`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/cache.rs src/main.rs
git commit -m "feat: cache discovered tasks with mtime validation"
```

---

### Task 6: Command rendering and argument tokenizer

**Files:**
- Create: `src/gradle/runner.rs`
- Modify: `src/gradle/mod.rs`
- Test: inline tests in `src/gradle/runner.rs`

**Interfaces:**
- Consumes: `project::EntryPoint`, `project::Project`.
- Produces: `runner::RunSpec { task_path: String, extra_args: Vec<String> }`, `runner::tokenize_args(&str) -> anyhow::Result<Vec<String>>`, `runner::shell_quote(&str) -> String`, `runner::render_command(&EntryPoint, &RunSpec) -> String`, `runner::build_command(&Project, &RunSpec) -> std::process::Command`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::project::EntryPoint;
    use std::path::PathBuf;

    #[test]
    fn tokenizes_plain_args() {
        let args = tokenize_args("--info -Pfoo=bar :app:assembleDebug").unwrap();
        assert_eq!(args, vec!["--info", "-Pfoo=bar", ":app:assembleDebug"]);
    }

    #[test]
    fn tokenizes_quoted_args_with_spaces() {
        let args = tokenize_args(r#"-Pmsg="hello world" -Pother='two words'"#).unwrap();
        assert_eq!(args, vec!["-Pmsg=hello world", "-Pother=two words"]);
    }

    #[test]
    fn keeps_globs_and_variables_literal() {
        let args = tokenize_args("-Pglob=*.kt -Pvar=$HOME `x`").unwrap();
        assert_eq!(args, vec!["-Pglob=*.kt", "-Pvar=$HOME", "`x`"]);
    }

    #[test]
    fn errors_on_unterminated_quote() {
        assert!(tokenize_args("-Pmsg=\"oops").is_err());
    }

    #[test]
    fn quotes_spaces_for_display() {
        assert_eq!(shell_quote("plain"), "plain");
        assert_eq!(shell_quote("two words"), "'two words'");
        assert_eq!(shell_quote("it's"), r#"'it'\''s'"#);
    }

    #[test]
    fn renders_wrapper_command_with_args() {
        let entry = EntryPoint::Wrapper(PathBuf::from("/p/gradlew"));
        let spec = RunSpec {
            task_path: ":app:assembleDebug".into(),
            extra_args: vec!["-Pfoo=bar".into(), "--info".into()],
        };
        assert_eq!(
            render_command(&entry, &spec),
            "./gradlew :app:assembleDebug -Pfoo=bar --info"
        );
    }

    #[test]
    fn renders_sh_wrapper_and_display_quotes_spaces() {
        let entry = EntryPoint::WrapperViaSh(PathBuf::from("/p/gradlew"));
        let spec = RunSpec { task_path: "run".into(), extra_args: vec!["-Pmsg=two words".into()] };
        assert_eq!(
            render_command(&entry, &spec),
            "sh ./gradlew run '-Pmsg=two words'"
        );
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test gradle::runner::tests`
Expected: FAIL — `tokenize_args` missing.

- [ ] **Step 3: Implement**

`tokenize_args` processes chars: whitespace splits outside quotes; `'` and `"` open/close quoting; `\` outside quotes escapes the next char; an unterminated quote is `bail!("unterminated quote")`; empty quoted tokens produce an empty string. No expansion of any kind.

`shell_quote` returns the input unchanged when every char is `[A-Za-z0-9_./:=@%+,^~-]`; otherwise wraps in single quotes and replaces each `'` with `'\''`.

`render_command` = `entry.label()`, then task path, then each extra arg, all shell-quoted, joined with single spaces. `build_command` uses `entry.program()` (no shell) and appends `task_path` plus extras.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test gradle::runner::tests`
Expected: 7 passed.

- [ ] **Step 5: Commit**

```bash
git add src/gradle/runner.rs src/gradle/mod.rs
git commit -m "feat: render gradle commands and tokenize extra args"
```

---

### Task 7: Runner — spawn, stream, exit status

**Files:**
- Modify: `src/gradle/runner.rs`
- Test: inline tests in `src/gradle/runner.rs`

**Interfaces:**
- Consumes: `model::LogLine`, `model::LogStream`, `model::ExitInfo`.
- Produces: `runner::RunnerMsg::{Spawned { command: String }, Log(LogLine), Finished(ExitInfo), FailedToStart(String)}`, `runner::Runner::spawn(&Project, &RunSpec, CancelPolicy) -> anyhow::Result<(Runner, Receiver<RunnerMsg>)>`, `runner::CancelPolicy { int_grace: Duration, term_grace: Duration }` with `Default` (3 s / 3 s) and `fast()` (100 ms / 100 ms), `runner::MAX_LINE_BYTES: usize = 32 * 1024`, `runner::read_lines(impl Read, LogStream, &Sender<RunnerMsg>)`.

- [ ] **Step 1: Add model types**

In `src/model.rs`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream { Stdout, Stderr }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine { pub stream: LogStream, pub bytes: Vec<u8> }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub cancelled: bool,
    pub killed: bool,
}
```

- [ ] **Step 2: Write the failing tests**

```rust
#[cfg(test)]
mod run_tests {
    use super::*;
    use crate::gradle::project::{EntryPoint, Project};
    use crate::model::{ExitInfo, LogStream};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn shim(dir: &TempDir, body: &str) -> Project {
        let path = dir.path().join("gradle");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Project { root: dir.path().to_path_buf(), entry: EntryPoint::OnPath(path) }
    }

    fn run(project: &Project) -> Vec<RunnerMsg> {
        let spec = RunSpec { task_path: "build".into(), extra_args: vec![] };
        let (runner, rx) = Runner::spawn(project, &spec, CancelPolicy::fast()).unwrap();
        let mut msgs = Vec::new();
        for msg in rx {
            msgs.push(msg);
        }
        drop(runner);
        msgs
    }

    fn text(msgs: &[RunnerMsg], stream: LogStream) -> Vec<String> {
        msgs.iter().filter_map(|m| match m {
            RunnerMsg::Log(l) if l.stream == stream => Some(String::from_utf8_lossy(&l.bytes).to_string()),
            _ => None,
        }).collect()
    }

    #[test]
    fn streams_stdout_and_stderr_then_finishes() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "echo hello\necho oops >&2\necho bye\nexit 7");
        let msgs = run(&project);
        assert_eq!(text(&msgs, LogStream::Stdout), vec!["hello", "bye"]);
        assert_eq!(text(&msgs, LogStream::Stderr), vec!["oops"]);
        let finished = msgs.iter().find_map(|m| match m { RunnerMsg::Finished(e) => Some(*e), _ => None }).unwrap();
        assert_eq!(finished, ExitInfo { code: Some(7), signal: None, cancelled: false, killed: false });
    }

    #[test]
    fn emits_the_exact_command_before_output() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "echo hi");
        let msgs = run(&project);
        match &msgs[0] {
            RunnerMsg::Spawned { command } => {
                assert!(command.starts_with(&project.entry.label()), "got: {command}");
                assert!(command.ends_with(" build"), "got: {command}");
            }
            other => panic!("first message was {other:?}"),
        }
    }

    #[test]
    fn preserves_ansi_bytes() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, r"printf '\033[31mred\033[0m\n'");
        let msgs = run(&project);
        let lines = text(&msgs, LogStream::Stdout);
        assert!(lines[0].contains("\u{1b}[31mred\u{1b}[0m"), "got: {lines:?}");
    }

    #[test]
    fn truncates_oversized_lines() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "head -c 40000 /dev/zero | tr '\\0' x; echo");
        let msgs = run(&project);
        let line = &text(&msgs, LogStream::Stdout)[0];
        assert!(line.len() <= MAX_LINE_BYTES + 32, "len {}", line.len());
        assert!(line.ends_with("[truncated]"), "got tail {:?}", &line[line.len()-20..]);
    }

    #[test]
    fn split_utf8_across_writes_is_intact() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, r"printf 'caf\303'; sleep 0.02; printf '\251\n'");
        let msgs = run(&project);
        assert_eq!(text(&msgs, LogStream::Stdout), vec!["café"]);
    }

    #[test]
    fn reports_spawn_failure() {
        let dir = TempDir::new().unwrap();
        let project = Project { root: dir.path().to_path_buf(), entry: EntryPoint::OnPath("/nonexistent/gradle".into()) };
        let spec = RunSpec { task_path: "build".into(), extra_args: vec![] };
        let (_runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::fast()).unwrap();
        let msgs: Vec<_> = rx.iter().collect();
        assert!(matches!(&msgs[0], RunnerMsg::FailedToStart(_)));
    }
}
```

`Spawned`'s command starts with `EntryPoint::OnPath(p).label()`, which is the absolute shim path (see Task 2).

`CancelPolicy::fast()` is `{ int_grace: 100ms, term_grace: 100ms }`, available in non-test builds too.

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test gradle::runner::run_tests`
Expected: FAIL — `Runner::spawn` missing.

- [ ] **Step 4: Implement spawn and streaming**

`spawn` builds the command, sets `stdin(null)`, pipes stdout/stderr, sets `process_group(0)` via `CommandExt`, spawns, and sends `Spawned { command }`. On spawn error it sends `FailedToStart` and returns `Ok` (the UI shows the error and stays in browsing). Reader threads call `read_lines` for each pipe; each line is `read_until(b'\n')`, trailing `\n`/`\r\n` stripped, and bytes beyond `MAX_LINE_BYTES` replaced by the first 32 KiB plus `… [truncated]`. A wait thread calls `child.wait()` and sends `Finished` with `code`, `signal` (`ExitStatusExt::signal`), and the cancel/kill flags. The receiver closes after `Finished`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test gradle::runner::run_tests`
Expected: 6 passed.

- [ ] **Step 6: Commit**

```bash
git add src/gradle/runner.rs src/model.rs
git commit -m "feat: spawn gradle and stream its output as log messages"
```

---

### Task 8: Runner cancellation with signal escalation

**Files:**
- Modify: `src/gradle/runner.rs`
- Test: inline tests in `src/gradle/runner.rs`

**Interfaces:**
- Produces: `Runner::cancel(&self)` (idempotent), `Runner::pid(&self) -> i32`. `CancelPolicy` is defined in Task 7.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod cancel_tests {
    use super::*;
    use crate::gradle::project::{EntryPoint, Project};
    use crate::model::ExitInfo;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use tempfile::TempDir;

    fn shim(dir: &TempDir, body: &str) -> Project {
        let path = dir.path().join("gradle");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Project { root: dir.path().to_path_buf(), entry: EntryPoint::OnPath(path) }
    }

    fn start(project: &Project) -> (Runner, std::sync::mpsc::Receiver<RunnerMsg>) {
        let spec = RunSpec { task_path: "build".into(), extra_args: vec![] };
        Runner::spawn(project, &spec, CancelPolicy::fast()).unwrap()
    }

    fn finished(rx: &std::sync::mpsc::Receiver<RunnerMsg>) -> ExitInfo {
        for msg in rx {
            if let RunnerMsg::Finished(e) = msg { return e; }
        }
        panic!("no finished message");
    }

    #[test]
    fn sigint_stops_a_cooperative_child() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "trap 'exit 130' INT\nsleep 10");
        let (runner, rx) = start(&project);
        std::thread::sleep(Duration::from_millis(100));
        runner.cancel();
        let exit = finished(&rx);
        assert!(exit.cancelled);
        assert!(!exit.killed);
        assert_eq!(exit.code, Some(130));
    }

    #[test]
    fn escalates_to_sigkill_when_child_ignores_signals() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "trap '' INT TERM\nsleep 10");
        let (runner, rx) = start(&project);
        std::thread::sleep(Duration::from_millis(100));
        runner.cancel();
        let exit = finished(&rx);
        assert!(exit.cancelled);
        assert!(exit.killed);
        assert_eq!(exit.signal, Some(9));
        assert_eq!(exit.code, None);
    }

    #[test]
    fn runner_exposes_child_pid() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "sleep 0.2");
        let (runner, _rx) = start(&project);
        assert!(runner.pid() > 0);
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test gradle::runner::cancel_tests`
Expected: FAIL — `Runner::cancel` missing.

- [ ] **Step 3: Implement cancellation**

`cancel` is idempotent: it sets `cancelled = true` once, sends `SIGINT` to `-pid` with `nix::sys::signal::killpg`, then spawns an escalation thread. That thread sleeps `int_grace`; if `finished` is still false it sends `SIGTERM`, sets `killed = true` only after the SIGKILL stage, sleeps `term_grace`, and sends `SIGKILL` if still unfinished. Exit reporting maps a signal termination to `signal: Some(n)`, `code: None`.

Note: `Finished` must be emitted exactly once and after both reader threads have drained (join readers before sending).

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test gradle::runner::cancel_tests`
Expected: 3 passed, under 5 seconds.

- [ ] **Step 5: Commit**

```bash
git add src/gradle/runner.rs
git commit -m "feat: cancel gradle runs with signal escalation"
```

---

### Task 9: Log ring buffer

**Files:**
- Create: `src/ui/mod.rs`, `src/ui/log.rs`
- Modify: `src/main.rs` (`mod ui;`)
- Test: inline tests in `src/ui/log.rs`

**Interfaces:**
- Consumes: `model::LogLine`.
- Produces: `ui::log::LogBuffer { .. }` with `new(capacity: usize) -> LogBuffer`, `push(&mut self, Vec<u8>)`, `clear(&mut self)`, `len(&self) -> usize`, `is_empty(&self) -> bool`, `follow(&self) -> bool`, `set_follow(&mut self, bool)`, `scroll_up(&mut self, usize)`, `scroll_down(&mut self, usize)`, `scroll_to_bottom(&mut self)`, `scroll_offset(&self) -> usize`, `visible(&self, height: usize) -> Vec<&[u8]>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_at_capacity() {
        let mut log = LogBuffer::new(3);
        for line in ["a", "b", "c", "d"] {
            log.push(line.as_bytes().to_vec());
        }
        assert_eq!(log.len(), 3);
        assert_eq!(log.visible(10), vec![b"b".as_slice(), b"c".as_slice(), b"d".as_slice()]);
    }

    #[test]
    fn visible_returns_last_height_lines() {
        let mut log = LogBuffer::new(100);
        for line in ["1", "2", "3", "4", "5"] {
            log.push(line.as_bytes().to_vec());
        }
        assert_eq!(log.visible(2), vec![b"4".as_slice(), b"5".as_slice()]);
    }

    #[test]
    fn scrolling_up_disables_follow_and_clamps() {
        let mut log = LogBuffer::new(100);
        for line in ["1", "2", "3"] {
            log.push(line.as_bytes().to_vec());
        }
        log.scroll_up(5);
        assert!(!log.follow());
        assert_eq!(log.scroll_offset(), 2);
        assert_eq!(log.visible(2), vec![b"1".as_slice(), b"2".as_slice()]);
        log.set_follow(true);
        assert_eq!(log.scroll_offset(), 0);
    }

    #[test]
    fn carriage_return_splits_into_separate_lines() {
        let mut log = LogBuffer::new(10);
        log.push(b"10%\r20%\r30%".to_vec());
        assert_eq!(log.len(), 3);
        assert_eq!(log.visible(3), vec![b"10%".as_slice(), b"20%".as_slice(), b"30%".as_slice()]);
    }

    #[test]
    fn empty_pushes_are_skipped() {
        let mut log = LogBuffer::new(10);
        log.push(b"\n".to_vec());
        assert!(log.is_empty());
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test ui::log::tests`
Expected: FAIL — `LogBuffer` missing.

- [ ] **Step 3: Implement the buffer**

`push` normalizes `\r\n` to `\n`, splits on `\r` and `\n`, skips empty segments, appends each to a `VecDeque`, and evicts from the front beyond `capacity`. Scrolling changes `scroll_offset`, clamped to `len - 1`; any `scroll_up` sets `follow = false`; `scroll_to_bottom` and `set_follow(true)` reset offset to 0. `visible(height)` starts at `len.saturating_sub(height + scroll_offset)` and takes up to `height` lines. `capacity` is 10_000 in production.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test ui::log::tests`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/ui/mod.rs src/ui/log.rs src/main.rs
git commit -m "feat: add a ring buffer for build output"
```

---

### Task 10: Keymap

**Files:**
- Create: `src/input.rs`
- Modify: `src/main.rs` (`mod input;`)
- Test: inline tests in `src/input.rs`

**Interfaces:**
- Produces: `input::InputMode { Normal, Filter, Args, Help }`, `input::Action` (variants: `Quit`, `Interrupt`, `OpenFilter`, `FilterChar(char)`, `Backspace`, `CloseInput`, `RunSelected`, `OpenArgs`, `ConfirmArgs`, `CancelBuild`, `Rerun`, `ToggleInternal`, `Refresh`, `ToggleFocus`, `Up`, `Down`, `PageUp`, `PageDown`, `Top`, `Bottom`, `ToggleFollow`, `OpenHelp`, `CloseHelp`), `input::map_key(KeyEvent, InputMode) -> Option<Action>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent { KeyEvent::new(code, KeyModifiers::NONE) }
    fn ctrl(c: char) -> KeyEvent { KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL) }

    #[test]
    fn normal_navigation_and_commands_map() {
        assert_eq!(map_key(key(KeyCode::Char('j')), InputMode::Normal), Some(Action::Down));
        assert_eq!(map_key(key(KeyCode::Char('k')), InputMode::Normal), Some(Action::Up));
        assert_eq!(map_key(key(KeyCode::Enter), InputMode::Normal), Some(Action::RunSelected));
        assert_eq!(map_key(key(KeyCode::Char('/')), InputMode::Normal), Some(Action::OpenFilter));
        assert_eq!(map_key(key(KeyCode::Char('?')), InputMode::Normal), Some(Action::OpenHelp));
        assert_eq!(map_key(key(KeyCode::Char('q')), InputMode::Normal), Some(Action::Quit));
        assert_eq!(map_key(key(KeyCode::Char('a')), InputMode::Normal), Some(Action::OpenArgs));
        assert_eq!(map_key(key(KeyCode::Char('c')), InputMode::Normal), Some(Action::CancelBuild));
        assert_eq!(map_key(key(KeyCode::Char('r')), InputMode::Normal), Some(Action::Rerun));
        assert_eq!(map_key(key(KeyCode::Char('t')), InputMode::Normal), Some(Action::ToggleInternal));
        assert_eq!(map_key(key(KeyCode::Char('R')), InputMode::Normal), Some(Action::Refresh));
        assert_eq!(map_key(key(KeyCode::Char('f')), InputMode::Normal), Some(Action::ToggleFollow));
        assert_eq!(map_key(key(KeyCode::Tab), InputMode::Normal), Some(Action::ToggleFocus));
        assert_eq!(map_key(key(KeyCode::Char('g')), InputMode::Normal), Some(Action::Top));
        assert_eq!(map_key(key(KeyCode::Char('G')), InputMode::Normal), Some(Action::Bottom));
    }

    #[test]
    fn ctrl_c_is_an_interrupt_not_a_quit() {
        assert_eq!(map_key(ctrl('c'), InputMode::Normal), Some(Action::Interrupt));
    }

    #[test]
    fn filter_mode_types_printable_chars() {
        assert_eq!(map_key(key(KeyCode::Char('a')), InputMode::Filter), Some(Action::FilterChar('a')));
        assert_eq!(map_key(key(KeyCode::Backspace), InputMode::Filter), Some(Action::Backspace));
        assert_eq!(map_key(key(KeyCode::Esc), InputMode::Filter), Some(Action::CloseInput));
        assert_eq!(map_key(key(KeyCode::Enter), InputMode::Filter), Some(Action::RunSelected));
        assert_eq!(map_key(key(KeyCode::Char('q')), InputMode::Filter), Some(Action::FilterChar('q')));
    }

    #[test]
    fn args_mode_confirms_and_cancels() {
        assert_eq!(map_key(key(KeyCode::Enter), InputMode::Args), Some(Action::ConfirmArgs));
        assert_eq!(map_key(key(KeyCode::Esc), InputMode::Args), Some(Action::CloseInput));
        assert_eq!(map_key(key(KeyCode::Char('#')), InputMode::Args), Some(Action::FilterChar('#')));
    }

    #[test]
    fn help_mode_closes_on_escape_q_and_question_mark() {
        assert_eq!(map_key(key(KeyCode::Esc), InputMode::Help), Some(Action::CloseHelp));
        assert_eq!(map_key(key(KeyCode::Char('q')), InputMode::Help), Some(Action::CloseHelp));
        assert_eq!(map_key(key(KeyCode::Char('?')), InputMode::Help), Some(Action::CloseHelp));
    }
}
```

Task 10's `FilterChar` is reused for args input; the app routes it by mode.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test input::tests`
Expected: FAIL — `map_key` missing.

- [ ] **Step 3: Implement the mapping**

Match on `(mode, key.code)`. Normal mode maps the table above plus arrows, `PgUp`/`PgDn`, `Home`→`Top`, `End`→`Bottom`, `Esc`→`CloseInput`. Filter/Args modes map `Char(c)` (ignoring `CONTROL`/`ALT` modifiers) to `FilterChar(c)`, `Backspace`→`Backspace`, `Enter`→`RunSelected`/`ConfirmArgs`, `Esc`→`CloseInput`, `Up`/`Down` still navigate. Help mode maps anything closing to `CloseHelp`. `Ctrl-C` always maps to `Interrupt`. Unknown keys return `None`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test input::tests`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/input.rs src/main.rs
git commit -m "feat: map key events to app actions"
```

---

### Task 11: UI frame, status bar, panic-safe terminal

**Files:**
- Create: `src/ui/status.rs`, `src/ui/test_util.rs`
- Modify: `src/ui/mod.rs`, `src/main.rs`
- Test: inline tests in `src/ui/status.rs`

**Interfaces:**
- Produces: `ui::draw(&mut Frame, &App)`, `ui::status::draw(&mut Frame, Rect, &App)`, `#[cfg(test)] ui::test_util::buffer_text(&Buffer) -> String`.

- [ ] **Step 1: Define the `App` skeleton**

Create `src/app.rs` with the struct fields the UI needs (`state`, `project`, `tasks`, `filter`, `filter_active`, `selected`, `show_internal`, `focus`, `log`, `run`, `pending_run`, `last_run`, `args_input`, `pending_args`, `command`, `started`, `exit`, `help`, `failure`, `spinner`, `notice`, `quit_armed_at`) and `App::new()`. Add `mod app;` to `src/main.rs`. Full behavior arrives in Task 14; for now methods may return defaults. Add `pub enum State { Booting, Discovering, Browsing, Running, Cancelling, Failed(Failure) }`, `pub struct Failure { pub title: String, pub body: String, pub hint: String }`, and `pub enum Focus { Tasks, Log }` in `src/app.rs`. Derive `Debug` on `State`, `Focus`, and `Failure`; tests format `State` in panic messages.

- [ ] **Step 2: Write the failing tests**

`src/ui/test_util.rs`:

```rust
use ratatui::buffer::Buffer;

pub fn buffer_text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}
```

`src/ui/status.rs` tests:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Focus, State};
    use crate::model::ExitInfo;
    use crate::ui::test_util::buffer_text;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn app() -> App {
        let mut app = App::new();
        app.state = State::Browsing;
        app.command = Some("./gradlew assemble".into());
        app
    }

    fn render(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| super::draw(f, f.area(), app)).unwrap();
        buffer_text(terminal.backend().buffer())
    }

    #[test]
    fn shows_the_exact_command() {
        let text = render(&app(), 80, 3);
        assert!(text.contains("$ ./gradlew assemble"), "got:\n{text}");
    }

    #[test]
    fn shows_exit_code_after_a_run() {
        let mut a = app();
        a.state = State::Browsing;
        a.exit = Some(ExitInfo { code: Some(0), signal: None, cancelled: false, killed: false });
        let text = render(&a, 80, 3);
        assert!(text.contains("exit 0"), "got:\n{text}");
    }

    #[test]
    fn shows_cancelled_state() {
        let mut a = app();
        a.exit = Some(ExitInfo { code: Some(130), signal: None, cancelled: true, killed: false });
        let text = render(&a, 80, 3);
        assert!(text.contains("cancelled"), "got:\n{text}");
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        let text = render(&app(), 40, 10);
        assert!(!text.is_empty());
    }

    #[test]
    fn focus_is_visible() {
        let mut a = app();
        a.focus = Focus::Log;
        let text = render(&a, 80, 3);
        assert!(text.contains("log"), "got:\n{text}");
    }
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test ui::status::tests`
Expected: FAIL — `ui::draw` / `status::draw` missing.

- [ ] **Step 4: Implement frame and status bar**

`ui::draw` splits the frame into: task pane (`Constraint::Percentage(45)`), log pane (`Min(3)`), and a 1-line footer with key hints; at `height < 12` the footer collapses and the task pane takes 50%. Status content, left to right: `$ <command>` (or `no command yet`), then spinner glyph (`⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏` cycling by `app.spinner`) plus `MM:SS` while running, then `exit N` (green) / `exit N` red for non-zero / `cancelled` / `killed` / `focus: log`.

`main.rs` gains terminal setup: `enable_raw_mode()`, `EnterAlternateScreen`, `Terminal::new(CrosstermBackend::new(stdout()))`, hides cursor, installs a panic hook that calls `disable_raw_mode()`, `LeaveAlternateScreen`, and `show_cursor()` before delegating to the previous hook.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test ui::status::tests`
Expected: 5 passed.

- [ ] **Step 6: Commit**

```bash
git add src/app.rs src/ui/mod.rs src/ui/status.rs src/ui/test_util.rs src/main.rs
git commit -m "feat: draw the tui frame and status bar"
```

---

### Task 12: Task list pane

**Files:**
- Create: `src/ui/tasks.rs`
- Modify: `src/ui/mod.rs`
- Test: inline tests in `src/ui/tasks.rs`

**Interfaces:**
- Consumes: `app::App`, `model::TaskList::groups`, `TaskList::filter`.
- Produces: `ui::tasks::draw(&mut Frame, Rect, &App)`, `ui::tasks::selected_task(&App) -> Option<&Task>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, State};
    use crate::model::TaskList;
    use crate::ui::test_util::buffer_text;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    const TASKS: &str = r#"{"schema":1,"root":"/p","tasks":[
      {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"Assembles the outputs","internal":false},
      {"projectPath":":app","name":"assembleDebug","path":":app:assembleDebug","group":"build","description":"Builds debug","internal":false},
      {"projectPath":":app","name":"help","path":":app:help","group":null,"description":null,"internal":true},
      {"projectPath":":app","name":"notes","path":":app:notes","group":null,"description":"Prints notes","internal":false}]}"#;

    fn app() -> App {
        let mut app = App::new();
        app.state = State::Browsing;
        app.tasks = TaskList::from_json(TASKS.as_bytes()).unwrap();
        app.tasks.sorted();
        app
    }

    fn render(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| super::draw(f, f.area(), app)).unwrap();
        buffer_text(terminal.backend().buffer())
    }

    #[test]
    fn renders_group_headers_and_tasks() {
        let text = render(&app(), 100, 20);
        assert!(text.contains("build"), "got:\n{text}");
        assert!(text.contains("assembleDebug"), "got:\n{text}");
        assert!(text.contains("Builds debug"), "got:\n{text}");
    }

    #[test]
    fn hides_internal_tasks_by_default_and_shows_on_toggle() {
        let hidden = render(&app(), 100, 20);
        assert!(!hidden.contains(":app:help"), "got:\n{hidden}");
        let mut a = app();
        a.show_internal = true;
        let shown = render(&a, 100, 20);
        assert!(shown.contains(":app:help"), "got:\n{shown}");
    }

    #[test]
    fn ungrouped_described_task_stays_visible() {
        let text = render(&app(), 100, 20);
        assert!(text.contains(":app:notes"), "got:\n{text}");
    }

    #[test]
    fn marks_the_selected_row() {
        let mut a = app();
        a.selected = 1;
        let text = render(&a, 100, 20);
        assert!(text.contains(">"), "got:\n{text}");
        assert_eq!(selected_task(&a).unwrap().name, "assemble");
    }

    #[test]
    fn long_descriptions_are_truncated_not_wrapped() {
        let mut a = app();
        a.tasks.tasks[0].description = Some("x".repeat(300));
        let text = render(&a, 60, 20);
        assert!(text.contains('…'), "got:\n{text}");
    }
}
```

The selected-index expectation follows the filtered order from Task 1: `["assembleDebug" (0), "assemble" (1), "notes" (2)]` by path. `selected = 1` must return `assemble`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test ui::tasks::tests`
Expected: FAIL — `draw` missing.

- [ ] **Step 3: Implement the pane**

Draw a `Block` titled ` Tasks ` with the project path on the right. Build rows from `TaskList::groups()` after filtering by `app.filter` and `show_internal`: group headers are non-selectable lines styled dim/bold, each task row is `<marker> <display_name>` padded, then the description in a right-hand column when width ≥ 60. Use `app.selected` as an index into the flattened selectable rows (`selected_task` uses the same filtered list). Long descriptions truncate with `…`, computed with `unicode-width` so wide glyphs do not overflow. Reserve the last line for the count: `12 of 240 tasks`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test ui::tasks::tests`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/ui/tasks.rs src/ui/mod.rs
git commit -m "feat: render the grouped task list"
```

---

### Task 13: Log pane

**Files:**
- Create: `src/ui/log.rs` (extend), `src/ui/ansi.rs`
- Modify: `src/ui/mod.rs`
- Test: inline tests in `src/ui/log.rs`, `src/ui/ansi.rs`

**Interfaces:**
- Produces: `ui::ansi::parse(&[u8]) -> Vec<Span<'static>>`, `ui::log::draw(&mut Frame, Rect, &App)`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn strips_ansi_and_keeps_text() {
    let spans = super::ansi::parse(b"\x1b[31mred\x1b[0m plain");
    let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(text, "red plain");
    assert_eq!(spans[0].style.fg, Some(ratatui::style::Color::Red));
}

#[test]
fn unknown_sequences_are_dropped() {
    let spans = super::ansi::parse(b"\x1b]0;title\x07hi");
    let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(text, "hi");
}

#[test]
fn invalid_utf8_is_replaced_not_dropped() {
    let spans = super::ansi::parse(b"a\xffb");
    let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(text.contains('a') && text.contains('b'), "got {text:?}");
}

#[test]
fn renders_tail_and_follow_indicator() {
    let mut app = App::new();
    app.log.push(b"one".to_vec());
    app.log.push(b"two".to_vec());
    let text = render(&app, 40, 6);
    assert!(text.contains("one") && text.contains("two"), "got:\n{text}");
    assert!(text.contains("follow"), "got:\n{text}");
}

#[test]
fn scrolled_log_shows_offset_hint() {
    let mut app = App::new();
    for i in 0..50 { app.log.push(format!("line{i}").into_bytes()); }
    app.log.scroll_up(3);
    let text = render(&app, 60, 12);
    assert!(text.contains("line46"), "got:\n{text}");
    assert!(!text.contains("follow on"), "got:\n{text}");
}
```

`render` is a small local helper using `TestBackend` like Task 12.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test ui::log::tests`
Expected: FAIL — `draw` / `ansi::parse` missing.

- [ ] **Step 3: Implement the ANSI parser and pane**

`ansi::parse` handles SGR (`ESC [ ... m`) for foreground/background/bold/dim/italic/underline and drops all other CSI/OSC sequences; it logs nothing. Text segments become `Span`s with the current style. Invalid UTF-8 is lossily replaced.

The pane draws a `Block` titled ` Output ` with a right-side indicator `follow on`, `follow off`, or `N lines back`. Before any run it shows the exact command that would run plus a hint line. Render `log.visible(area.height - 2)` through `ansi::parse`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test ui::log::tests ui::ansi::tests`
Expected: 10 passed (7 log, 3 ANSI).

- [ ] **Step 5: Commit**

```bash
git add src/ui/ansi.rs src/ui/log.rs src/ui/mod.rs
git commit -m "feat: render build output with ansi colors"
```

---

### Task 14: App state machine

**Files:**
- Modify: `src/app.rs`
- Test: inline tests in `src/app.rs`

**Interfaces:**
- Consumes: everything above.
- Produces: `app::Control { Continue, Quit }`, `App::filtered(&self) -> Vec<&Task>`, `App::apply(&mut self, Action) -> Control`, `App::handle_discovery(&mut self, Result<DiscoveryOutput>)`, `App::handle_runner_msg(&mut self, RunnerMsg)`, `App::mode(&self) -> InputMode`, `App::take_pending_run(&mut self) -> Option<RunSpec>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::discovery::DiscoveryOutput;
    use crate::gradle::runner::{RunSpec, RunnerMsg};
    use crate::input::{Action, InputMode};
    use crate::model::{ExitInfo, LogLine, LogStream, TaskList};

    const TASKS: &str = r#"{"schema":1,"root":"/p","tasks":[
      {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false},
      {"projectPath":":app","name":"test","path":":app:test","group":"verification","description":"T","internal":false}]}"#;

    fn app() -> App {
        let mut app = App::new();
        app.handle_discovery(Ok(DiscoveryOutput {
            list: TaskList::from_json(TASKS.as_bytes()).unwrap(),
            warning: None,
        }));
        app
    }

    #[test]
    fn discovery_success_enters_browsing() {
        let app = app();
        assert!(matches!(app.state, State::Browsing));
        assert_eq!(app.filtered().len(), 2);
    }

    #[test]
    fn discovery_failure_enters_failed_with_body() {
        let mut app = App::new();
        app.handle_discovery(Err(anyhow::anyhow!("gradle exploded\nline two")));
        match &app.state {
            State::Failed(f) => {
                assert!(f.title.contains("discovery"), "title: {}", f.title);
                assert!(f.body.contains("line two"), "body: {}", f.body);
                assert!(!f.hint.is_empty());
            }
            other => panic!("state was {other:?}"),
        }
    }

    #[test]
    fn navigation_moves_selection_and_clamps() {
        let mut app = app();
        app.apply(Action::Down);
        app.apply(Action::Down);
        assert_eq!(app.selected, 1);
        app.apply(Action::Up);
        app.apply(Action::Up);
        assert_eq!(app.selected, 0);
        app.apply(Action::Bottom);
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn filter_narrows_the_visible_list() {
        let mut app = app();
        app.apply(Action::OpenFilter);
        for c in "test".chars() { app.apply(Action::FilterChar(c)); }
        assert_eq!(app.mode(), InputMode::Filter);
        assert_eq!(app.filtered().len(), 1);
        app.apply(Action::CloseInput);
        assert_eq!(app.filtered().len(), 2);
        assert!(app.filter.is_empty());
    }

    #[test]
    fn enter_while_running_is_refused() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec![] });
        app.apply(Action::RunSelected);
        assert!(app.notice.as_deref().unwrap_or("").contains("already running"));
    }

    #[test]
    fn interrupt_while_running_cancels_instead_of_quitting() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec![] });
        let control = app.apply(Action::Interrupt);
        assert!(matches!(control, Control::Continue));
        assert!(matches!(app.state, State::Cancelling));
    }

    #[test]
    fn quit_asks_for_confirmation_while_running() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec![] });
        let control = app.apply(Action::Quit);
        assert!(matches!(control, Control::Continue));
        assert!(app.notice.as_deref().unwrap_or("").contains("press q again"));
        let again = app.apply(Action::Quit);
        assert!(matches!(again, Control::Quit));
    }

    #[test]
    fn finished_run_is_recorded_and_output_kept() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec![] });
        app.handle_runner_msg(RunnerMsg::Log(LogLine { stream: LogStream::Stdout, bytes: b"hi".to_vec() }));
        app.handle_runner_msg(RunnerMsg::Finished(ExitInfo { code: Some(0), signal: None, cancelled: false, killed: false }));
        assert!(matches!(app.state, State::Browsing));
        assert_eq!(app.log.len(), 1);
        assert_eq!(app.last_run.as_ref().unwrap().task_path, ":app:test");
    }

    #[test]
    fn rerun_uses_last_task_and_args() {
        let mut app = app();
        app.last_run = Some(RunSpec { task_path: ":app:test".into(), extra_args: vec!["--info".into()] });
        app.apply(Action::Rerun);
        assert_eq!(app.run.as_ref().unwrap().task_path, ":app:test");
        assert_eq!(app.run.as_ref().unwrap().extra_args, vec!["--info"]);
        assert_eq!(app.pending_run.as_ref().unwrap().task_path, ":app:test");
    }

    #[test]
    fn args_prompt_starts_from_last_args_and_splits_on_confirm() {
        let mut app = app();
        app.last_run = Some(RunSpec { task_path: ":assemble".into(), extra_args: vec!["--info".into()] });
        app.apply(Action::OpenArgs);
        assert_eq!(app.args_input.as_deref(), Some("--info"));
        app.args_input = Some("--offline -Pfoo=bar".into());
        app.apply(Action::ConfirmArgs);
        assert!(app.args_input.is_none());
        assert_eq!(app.pending_args, vec!["--offline", "-Pfoo=bar"]);
    }

    #[test]
    fn toggle_internal_flips_visibility() {
        let mut app = app();
        assert!(!app.show_internal);
        app.apply(Action::ToggleInternal);
        assert!(app.show_internal);
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test app::tests`
Expected: FAIL — `apply` missing.

- [ ] **Step 3: Implement the state machine**

- `filtered()` returns `tasks.filter(&filter)` minus internals unless `show_internal`.
- `apply` dispatches one action. Navigation clamps to `[0, len-1]`; `Down`/`Up` also scroll the log when `focus == Log`.
- `OpenFilter` sets `filter_active = true`; `CloseInput` clears filter and args prompt depending on `mode()`.
- `RunSelected` refuses unless `state == Browsing`, else builds a `RunSpec` from the selected task plus `pending_args`, then sets `run`, `pending_run`, `command`, `started`, `state = Running`, and clears `exit`. `Rerun` does the same with `last_run`.
- `CancelBuild` sets `state = Cancelling` only when running (the main loop calls `Runner::cancel`).
- `Interrupt` cancels when running, otherwise quits.
- `Quit` while running sets `notice = "build running — press q again to quit"` and requires a second `Quit` within 2 s (track `quit_armed_at: Option<Instant>`).
- `handle_discovery` stores the sorted list and either `Browsing` or `Failed { title: "task discovery failed", body: last 20 lines, hint: "press R to retry" }`.
- `handle_runner_msg` stores the command on `Spawned`, appends logs, sets `exit` on finish, records `last_run`, resets `state` to `Browsing`, and on `FailedToStart` sets `notice` and returns to `Browsing`.
- `mode()` returns `Help` if `help`, `Args` if `args_input.is_some()`, `Filter` if `filter_active`, else `Normal`.
- `take_pending_run` returns and clears `pending_run`; the main loop owns spawning, so `App` stays testable without processes. `apply` never spawns.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test app::tests`
Expected: 11 passed.

- [ ] **Step 5: Commit**

```bash
git add src/app.rs
git commit -m "feat: wire the app state machine and run lifecycle"
```

---

### Task 15: Event loop, CLI entry, and end-to-end binary test

**Files:**
- Modify: `src/main.rs`
- Create: `tests/cli.rs`
- Test: `tests/cli.rs`

**Interfaces:**
- Produces: `main::parse_args(Vec<String>) -> anyhow::Result<Invocation>`, `enum Invocation { Run { start: PathBuf }, Help, Version }`, `Usage` text.

- [ ] **Step 1: Write the failing tests**

`tests/cli.rs`:

```rust
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_gradle-tui"))
}

#[test]
fn help_prints_usage_and_exits_zero() {
    let out = bin().arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("gradle-tui [PATH]"), "got:\n{text}");
    assert!(text.contains("/ search"), "got:\n{text}");
}

#[test]
fn version_prints_a_semver() {
    let out = bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.trim().starts_with("gradle-tui "), "got:\n{text}");
}

#[test]
fn unknown_flag_fails_with_a_message() {
    let out = bin().arg("--nope").output().unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("unknown argument: --nope"), "got:\n{text}");
}
```

The third test pins the exact stderr text `unknown argument: --nope` and usage on the following line.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test cli`
Expected: FAIL — `--help` not handled.

- [ ] **Step 3: Implement the loop and CLI**

`main` parses args, handles `Help`/`Version` by printing and returning, otherwise resolves the start dir (default cwd), then runs `run_tui(start)`. Usage text starts with `gradle-tui [PATH]` and includes a key hint line containing `/ search`, `enter run`, `a args`, `c cancel`, `r rerun`, `? help`. `run_tui` sets up the terminal, spawns an input thread (crossterm `event::poll(100ms)` + `read`), spawns discovery on a thread (`Cache::user()` load, else `discover`, then store), and loops:

```rust
for msg in discovery_rx.try_iter() { app.handle_discovery(msg); }
for msg in runner_rx.try_iter() { app.handle_runner_msg(msg); }
while let Ok(ev) = input_rx.try_recv() { if let Some(action) = map_key(ev, app.mode()) { ... } }
```

Each iteration: advance `spinner` every 100 ms, poll runners, draw, then block on `input_rx.recv_timeout(100ms)` when idle (redraw at least 10x/s while running). After applying an action, call `app.take_pending_run()`; when it yields a spec, spawn the runner with `CancelPolicy::default()` and keep `(Runner, Receiver)` in loop variables. On `Control::Quit` break. `CancelBuild`/`Interrupt` call `runner.cancel()`, then drop the runner when `Finished` arrives. Restore the terminal in all paths, including after a `?`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test cli`
Expected: 3 passed.

- [ ] **Step 5: Manual smoke against a real project**

Run inside `~/StudioProjects/ghost-rain`:
```bash
cargo run --manifest-path ~/repos/gradle-tui/Cargo.toml -- .
```
Expected: task list appears within one configuration cycle, `/assembleDebug` filters, `Enter` runs, output streams, `c` cancels, `q` exits with the terminal restored. Then run the same inside `~/repos/GitComet`.

- [ ] **Step 6: Commit**

```bash
git add src/main.rs tests/cli.rs
git commit -m "feat: run the tui event loop and handle cli arguments"
```

---

### Task 16: Docs, formatting, release build

**Files:**
- Create: `README.md`, `LICENSE` (MIT)
- Modify: `Cargo.toml` (description, license, repository)

**Interfaces:** none.

- [ ] **Step 1: Write README**

Include: what it is, install (`cargo install --path .`), usage (`gradle-tui [PATH]`), the full keybind table from the spec, the no-project-footprint note (only Gradle's own `.gradle/` and `build/` appear), the cache location, and the fallback behavior for older Gradle versions.

- [ ] **Step 2: Run the full quality gate**

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```
Expected: all pass; `target/release/gradle-tui` exists.

- [ ] **Step 3: Verify no project writes**

```bash
find ~/StudioProjects/ghost-rain -maxdepth 3 -name '*gradle-tui*'
```
Expected: no output. Only Gradle's own `.gradle/` (and `build/` if a task ran) appears in the project.

- [ ] **Step 4: Commit**

```bash
git add README.md LICENSE Cargo.toml
git commit -m "docs: document usage, keys, and footprint"
```

---

## Self-Review Notes

- Spec coverage: project detection (T2), discovery + init script (T3), fallback (T4), cache (T5), command/args (T6), streaming/exit (T7), cancel (T8), log buffer (T9), keys (T10), layout/status (T11), task list (T12), log rendering (T13), state machine (T14), CLI/loop (T15), docs (T16). Spec's "Run history + saved logs" is out of scope and correctly absent.
- Tests for each Review Focus line: chunking/truncation (T7, T9), tiny terminal (T11), Ctrl-C (T14), literal args (T6), classification (T1, T12).
- Signature consistency: `run_dump`/`run_fallback`/`discover` all return `anyhow::Result`; `TaskList::from_json` is the single JSON entry point; `RunSpec` is used unchanged from T6 through T14; `Cache` takes `&Path, &EntryPoint` everywhere.
- Known plan-level decisions left to the implementer: exact widget styling, spinner timing, and cache write atomicity details. All are cosmetic or already constrained above.
