use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::gradle::project::Project;
use crate::model::{Task, TaskList};

pub const INIT_SCRIPT: &str = include_str!("init.gradle");
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(180);
pub const FALLBACK_TIMEOUT: Duration = Duration::from_secs(180);
const CANCEL_POLL: Duration = Duration::from_millis(50);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub struct DiscoveryOutput {
    pub list: TaskList,
    pub warning: Option<String>,
}

pub fn dump_args(init: &Path, out: &Path, no_configuration_cache: bool) -> Vec<String> {
    let mut args = vec![
        "-I".to_string(),
        init.display().to_string(),
        format!("-PgradleTuiOut={}", out.display()),
        "gradleTuiDump".to_string(),
        "-Dorg.gradle.configureondemand=false".to_string(),
        "--quiet".to_string(),
        "--console=plain".to_string(),
    ];
    if no_configuration_cache {
        args.push("--no-configuration-cache".to_string());
    }
    args
}

pub fn build_dump_command(
    project: &Project,
    init: &Path,
    out: &Path,
    no_configuration_cache: bool,
) -> Command {
    let (program, prefix) = project.entry.program();
    let mut command = Command::new(program);
    command
        .current_dir(&project.root)
        .args(prefix)
        .args(dump_args(init, out, no_configuration_cache));
    command
}

pub fn parse_dump_json(bytes: &[u8]) -> anyhow::Result<TaskList> {
    TaskList::from_json(bytes)
}

fn output_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(stderr));
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(20);
    lines[start..].join("\n")
}

fn spawn_reader<R: Read + Send + 'static>(reader: Option<R>, tx: Sender<Vec<u8>>) {
    let Some(mut reader) = reader else {
        return;
    };
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = reader.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
}

fn collect_output(rx: &Receiver<Vec<u8>>) -> Vec<u8> {
    rx.recv_timeout(DRAIN_TIMEOUT).unwrap_or_default()
}

fn kill_group(pid: i32) {
    let _ = nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    );
}

#[cfg(test)]
pub fn output_with_timeout(command: Command, timeout: Duration) -> anyhow::Result<Output> {
    output_with_timeout_cancellable(command, timeout, None)
}

pub fn output_with_timeout_cancellable(
    mut command: Command,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> anyhow::Result<Output> {
    use std::os::unix::process::CommandExt;

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    crate::gradle::runner::reset_signal_mask(&mut command);
    let mut child = command.spawn().context("failed to start gradle")?;
    let pid = child.id() as i32;

    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    spawn_reader(child.stdout.take(), stdout_tx);
    spawn_reader(child.stderr.take(), stderr_tx);

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                kill_group(pid);
                let _ = child.wait();
                return Err(error).context("waiting for gradle");
            }
        }
        if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            kill_group(pid);
            let _ = child.wait();
            let stdout = collect_output(&stdout_rx);
            let stderr = collect_output(&stderr_rx);
            let tail = output_tail(&stdout, &stderr);
            if tail.is_empty() {
                bail!("gradle discovery cancelled");
            }
            bail!("gradle discovery cancelled\n{tail}");
        }
        if Instant::now() >= deadline {
            kill_group(pid);
            let _ = child.wait();
            let stdout = collect_output(&stdout_rx);
            let stderr = collect_output(&stderr_rx);
            let tail = output_tail(&stdout, &stderr);
            if tail.is_empty() {
                bail!("gradle timed out after {}s", timeout.as_secs());
            }
            bail!("gradle timed out after {}s\n{tail}", timeout.as_secs());
        }
        std::thread::sleep(CANCEL_POLL);
    };

    let stdout = collect_output(&stdout_rx);
    let stderr = collect_output(&stderr_rx);
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn dump_and_read(
    project: &Project,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    no_configuration_cache: bool,
) -> anyhow::Result<TaskList> {
    let mut init = tempfile::Builder::new()
        .prefix("gradle-tui-init-")
        .suffix(".gradle")
        .tempfile()?;
    init.write_all(INIT_SCRIPT.as_bytes())?;

    let out_dir = tempfile::tempdir()?;
    let out = out_dir.path().join("tasks.json");

    let output = output_with_timeout_cancellable(
        build_dump_command(project, init.path(), &out, no_configuration_cache),
        timeout,
        cancel,
    )?;

    if !output.status.success() {
        bail!(
            "gradle task discovery failed with {}\n{}",
            output.status,
            output_tail(&output.stdout, &output.stderr)
        );
    }

    let bytes = fs::read(&out).with_context(|| {
        format!(
            "gradle did not write the task dump to {} (output:\n{})",
            out.display(),
            output_tail(&output.stdout, &output.stderr)
        )
    })?;
    parse_dump_json(&bytes)
}

#[cfg(test)]
pub fn run_dump(project: &Project) -> anyhow::Result<TaskList> {
    run_dump_with(project, DISCOVERY_TIMEOUT, None, true)
}

pub fn run_dump_with(
    project: &Project,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    no_configuration_cache: bool,
) -> anyhow::Result<TaskList> {
    dump_and_read(project, timeout, cancel, no_configuration_cache)
}

fn last_segment(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

pub fn parse_tasks_text(text: &str) -> TaskList {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let mut tasks = Vec::new();
    let mut group: Option<String> = None;

    for (index, line) in lines.iter().enumerate() {
        if line.is_empty() || line.starts_with('>') || line.starts_with("-----") {
            continue;
        }
        let next_is_underline = lines
            .get(index + 1)
            .map(|next| !next.is_empty() && next.chars().all(|c| c == '-') && !line.contains(" - "))
            .unwrap_or(false);
        if next_is_underline {
            let header = line.trim();
            let name = header.strip_suffix(" tasks").unwrap_or(header);
            group = if name.eq_ignore_ascii_case("other") {
                None
            } else {
                Some(name.to_string())
            };
            continue;
        }

        let Some((name, description)) = line.split_once(" - ") else {
            if !line.contains(char::is_whitespace) {
                let path = if line.starts_with(':') {
                    line.to_string()
                } else {
                    format!(":{line}")
                };
                tasks.push(Task {
                    project_path: project_path_of(&path),
                    name: last_segment(line).to_string(),
                    path,
                    group: group.clone(),
                    description: None,
                    internal: group.is_none(),
                });
            }
            continue;
        };

        if name.contains(char::is_whitespace) {
            continue;
        }
        let path = if name.starts_with(':') {
            name.to_string()
        } else {
            format!(":{name}")
        };
        tasks.push(Task {
            project_path: project_path_of(&path),
            name: last_segment(name).to_string(),
            path,
            group: group.clone(),
            description: Some(description.trim().to_string()),
            internal: group.is_none() && description.trim().is_empty(),
        });
    }

    TaskList {
        schema: 1,
        root: String::new(),
        gradle_version: None,
        tasks,
    }
}

fn project_path_of(path: &str) -> String {
    match path.rsplit_once(':') {
        Some(("", _)) | None => ":".to_string(),
        Some((prefix, _)) => prefix.to_string(),
    }
}

fn fallback_args(no_configuration_cache: bool) -> Vec<&'static str> {
    let mut args = vec!["tasks", "--all", "--console=plain"];
    if no_configuration_cache {
        args.push("--no-configuration-cache");
    }
    args
}

pub fn build_fallback_command(project: &Project, no_configuration_cache: bool) -> Command {
    let (program, prefix) = project.entry.program();
    let mut command = Command::new(program);
    command
        .current_dir(&project.root)
        .args(prefix)
        .args(fallback_args(no_configuration_cache));
    command
}

pub fn run_fallback_with(
    project: &Project,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    no_configuration_cache: bool,
) -> anyhow::Result<TaskList> {
    let output = output_with_timeout_cancellable(
        build_fallback_command(project, no_configuration_cache),
        timeout,
        cancel,
    )?;
    if !output.status.success() {
        bail!(
            "gradle tasks failed with {}\n{}",
            output.status,
            output_tail(&output.stdout, &output.stderr)
        );
    }
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(parse_tasks_text(&text))
}

fn is_legacy_configuration_cache_error(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("no-configuration-cache") || text.contains("unknown command-line option")
}

fn discover_attempt(
    project: &Project,
    cancel: Option<&AtomicBool>,
    no_configuration_cache: bool,
) -> anyhow::Result<DiscoveryOutput> {
    let dump_error = match run_dump_with(project, DISCOVERY_TIMEOUT, cancel, no_configuration_cache)
    {
        Ok(list) if !list.tasks.is_empty() => {
            return Ok(DiscoveryOutput {
                list,
                warning: None,
            });
        }
        Ok(_) => "dump returned no tasks".to_string(),
        Err(error) => format!("{error:#}"),
    };
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        bail!("gradle discovery cancelled");
    }
    match run_fallback_with(project, FALLBACK_TIMEOUT, cancel, no_configuration_cache) {
        Ok(list) if !list.tasks.is_empty() => Ok(DiscoveryOutput {
            list,
            warning: Some(format!(
                "task dump failed ({dump_error}); fell back to tasks --all"
            )),
        }),
        Ok(_) => {
            bail!("no tasks found. dump: {dump_error}; fallback: tasks --all returned no tasks")
        }
        Err(fallback_error) => {
            bail!("task discovery failed.\ndump: {dump_error}\nfallback: {fallback_error:#}")
        }
    }
}

#[cfg(test)]
pub fn discover(project: &Project) -> anyhow::Result<DiscoveryOutput> {
    discover_cancellable(project, None)
}

pub fn discover_cancellable(
    project: &Project,
    cancel: Option<&AtomicBool>,
) -> anyhow::Result<DiscoveryOutput> {
    match discover_attempt(project, cancel, true) {
        Err(error) if is_legacy_configuration_cache_error(&error) => {
            discover_attempt(project, cancel, false)
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::project::EntryPoint;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;
    use tempfile::TempDir;

    fn shim(dir: &TempDir, body: &str) -> EntryPoint {
        let path = dir.path().join("gradle");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        EntryPoint::OnPath(path)
    }

    #[test]
    fn dump_args_name_init_output_and_task() {
        let args = dump_args(
            Path::new("/tmp/init.gradle"),
            Path::new("/tmp/out.json"),
            true,
        );
        assert!(args.contains(&"-I".to_string()));
        assert!(args.contains(&"/tmp/init.gradle".to_string()));
        assert!(args.contains(&"-PgradleTuiOut=/tmp/out.json".to_string()));
        assert!(args.contains(&"gradleTuiDump".to_string()));
        assert!(args.contains(&"--console=plain".to_string()));
        assert!(args.contains(&"--quiet".to_string()));
        assert!(args.contains(&"-Dorg.gradle.configureondemand=false".to_string()));
        assert!(args.contains(&"--no-configuration-cache".to_string()));
    }

    #[test]
    fn discovery_command_times_out() {
        let dir = TempDir::new().unwrap();
        let project = Project {
            root: dir.path().to_path_buf(),
            entry: shim(&dir, "sleep 5"),
        };
        let out = dir.path().join("out.json");
        let command = build_dump_command(&project, Path::new("/tmp/init.gradle"), &out, true);
        let started = std::time::Instant::now();
        let error =
            output_with_timeout(command, std::time::Duration::from_millis(100)).unwrap_err();
        assert!(format!("{error:#}").contains("timed out"), "got: {error:#}");
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
    }

    #[test]
    fn dump_command_runs_in_the_project_root() {
        let dir = TempDir::new().unwrap();
        let project = Project {
            root: dir.path().to_path_buf(),
            entry: EntryPoint::OnPath(dir.path().join("gradle")),
        };
        let command = build_dump_command(
            &project,
            Path::new("/tmp/init.gradle"),
            Path::new("/tmp/out.json"),
            true,
        );
        assert_eq!(command.get_current_dir(), Some(dir.path()));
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
        let project = Project {
            root: dir.path().to_path_buf(),
            entry,
        };
        let list = run_dump(&project).unwrap();
        assert_eq!(list.tasks.len(), 1);
        assert_eq!(list.tasks[0].name, "assemble");
        assert_eq!(list.gradle_version.as_deref(), Some("9.9.3"));
    }

    #[test]
    fn run_dump_fails_when_json_is_missing() {
        let dir = TempDir::new().unwrap();
        let entry = shim(&dir, "exit 0");
        let project = Project {
            root: dir.path().to_path_buf(),
            entry,
        };
        assert!(run_dump(&project).is_err());
    }

    #[test]
    fn dump_drains_large_stdout_while_the_child_runs() {
        let dir = TempDir::new().unwrap();
        let entry = shim(
            &dir,
            r#"out=""
for a in "$@"; do
  case "$a" in -PgradleTuiOut=*) out="${a#-PgradleTuiOut=}" ;; esac
done
cat > "$out" <<'EOF'
{"schema":1,"root":"/p","tasks":[
  {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false}]}
EOF
i=0
while [ "$i" -lt 4000 ]; do
  printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'
  i=$((i+1))
done"#,
        );
        let project = Project {
            root: dir.path().to_path_buf(),
            entry,
        };
        let started = std::time::Instant::now();
        let list =
            run_dump_with(&project, Duration::from_secs(3), None, true).expect("dump succeeds");
        assert_eq!(list.tasks.len(), 1);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn fallback_times_out_instead_of_hanging() {
        let dir = TempDir::new().unwrap();
        let entry = shim(&dir, "sleep 10");
        let project = Project {
            root: dir.path().to_path_buf(),
            entry,
        };
        let started = std::time::Instant::now();
        let error =
            run_fallback_with(&project, Duration::from_millis(150), None, true).unwrap_err();
        assert!(format!("{error:#}").contains("timed out"), "got: {error:#}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn cancellation_kills_the_discovery_process_group() {
        let dir = TempDir::new().unwrap();
        let project = Project {
            root: dir.path().to_path_buf(),
            entry: shim(&dir, "sleep 10"),
        };
        let command = build_dump_command(
            &project,
            Path::new("/tmp/init.gradle"),
            &dir.path().join("out.json"),
            true,
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&cancel);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            signal.store(true, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        let error =
            output_with_timeout_cancellable(command, Duration::from_secs(10), Some(&cancel))
                .unwrap_err();
        assert!(format!("{error:#}").contains("cancelled"), "got: {error:#}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn legacy_gradle_retries_without_configuration_cache() {
        let dir = TempDir::new().unwrap();
        let entry = shim(
            &dir,
            r#"case "$*" in
  *--no-configuration-cache*)
    echo "Unknown command-line option '--no-configuration-cache'." >&2
    exit 1 ;;
esac
case "$*" in
  *gradleTuiDump*)
    out=""
    for a in "$@"; do
      case "$a" in -PgradleTuiOut=*) out="${a#-PgradleTuiOut=}" ;; esac
    done
    cat > "$out" <<'EOF'
{"schema":1,"root":"/p","tasks":[
  {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false}]}
EOF
    ;;
  *)
    echo "Build tasks"
    echo "-----------"
    echo "assemble - Assembles the outputs."
    ;;
esac"#,
        );
        let project = Project {
            root: dir.path().to_path_buf(),
            entry,
        };
        let output = discover(&project).expect("legacy retry succeeds");
        assert_eq!(output.list.tasks.len(), 1);
        assert!(output.warning.is_none());
    }

    #[test]
    fn parse_dump_rejects_garbage() {
        assert!(parse_dump_json(b"not json").is_err());
    }

    #[test]
    fn parses_groups_descriptions_and_subprojects() {
        let text = include_str!("../../tests/fixtures/tasks-gradle9.txt");
        let mut list = parse_tasks_text(text);
        list.sorted();
        assert_eq!(list.tasks.len(), 3);
        let apk = list
            .tasks
            .iter()
            .find(|t| t.name == "assembleDebug")
            .unwrap();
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
        assert_eq!(names, vec!["assemble", "build", "clean", "lint"]);
        let clean = list.tasks.iter().find(|t| t.name == "clean").unwrap();
        assert_eq!(clean.group, None);
    }

    #[test]
    fn grouped_task_without_a_description_is_not_internal() {
        let list = parse_tasks_text("Build tasks\n-----------\n:app:grpNoDesc\n");
        let task = list
            .tasks
            .iter()
            .find(|task| task.name == "grpNoDesc")
            .unwrap();
        assert_eq!(task.group.as_deref(), Some("Build"));
        assert!(!task.internal);
    }

    #[test]
    fn other_section_means_ungrouped_and_internal() {
        let list = parse_tasks_text("Other tasks\n-----------\n:app:internalThing\n");
        let task = list
            .tasks
            .iter()
            .find(|task| task.name == "internalThing")
            .unwrap();
        assert_eq!(task.group, None);
        assert!(task.internal);
    }

    #[test]
    fn group_headers_are_unique_after_sorting() {
        let text = include_str!("../../tests/fixtures/tasks-gradle9.txt");
        let mut list = parse_tasks_text(text);
        list.sorted();
        let labels: Vec<String> = list.groups().into_iter().map(|(label, _)| label).collect();
        let mut unique = labels.clone();
        unique.dedup();
        assert_eq!(labels, unique);
    }

    #[test]
    fn discover_errors_when_both_attempts_find_no_tasks() {
        let dir = TempDir::new().unwrap();
        let entry = shim(
            &dir,
            r#"case "$*" in
  *gradleTuiDump*) out=""
    for a in "$@"; do
      case "$a" in -PgradleTuiOut=*) out="${a#-PgradleTuiOut=}" ;; esac
    done
    printf '{"schema":1,"tasks":[]}' > "$out" ;;
  *) echo "Tasks runnable from root project" ;;
esac"#,
        );
        let project = Project {
            root: dir.path().to_path_buf(),
            entry,
        };
        let error = discover(&project).unwrap_err();
        assert!(format!("{error:#}").contains("no tasks"), "got: {error:#}");
    }

    #[test]
    fn undescribed_task_is_internal() {
        let text = include_str!("../../tests/fixtures/tasks-gradle9.txt");
        let list = parse_tasks_text(text);
        let thing = list
            .tasks
            .iter()
            .find(|t| t.name == "internalThing")
            .unwrap();
        assert!(thing.internal);
    }

    #[test]
    fn noise_lines_are_ignored() {
        let text = "> Task :tasks\n\nSome welcome banner\n";
        assert!(parse_tasks_text(text).tasks.is_empty());
    }
}

#[cfg(test)]
mod smoke_tests {
    use super::*;
    use crate::gradle::project::find_project;

    #[test]
    #[ignore]
    fn dumps_the_committed_fixture() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello");
        let project = find_project(&root, std::env::var_os("PATH").as_deref()).unwrap();
        let list = run_dump(&project).unwrap();
        assert!(list.tasks.iter().any(|task| task.name == "hello"));
    }

    #[test]
    #[ignore]
    fn dumps_a_real_project() {
        let dir = std::env::var("GRADLE_TUI_SMOKE_DIR").expect("set GRADLE_TUI_SMOKE_DIR");
        let project = find_project(
            std::path::Path::new(&dir),
            std::env::var_os("PATH").as_deref(),
        )
        .unwrap();
        let started = std::time::Instant::now();
        let list = run_dump(&project).unwrap();
        eprintln!("tasks={} in {:?}", list.tasks.len(), started.elapsed());
        assert!(!list.tasks.is_empty());
    }
}
