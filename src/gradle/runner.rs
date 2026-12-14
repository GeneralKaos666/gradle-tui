use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use crate::gradle::project::{EntryPoint, Project};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::model::{ExitInfo, LogLine, LogStream};

pub const MAX_LINE_BYTES: usize = 32 * 1024;
pub const RUNNER_CHANNEL_CAPACITY: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelPolicy {
    pub int_grace: Duration,
    pub term_grace: Duration,
}

impl Default for CancelPolicy {
    fn default() -> Self {
        CancelPolicy {
            int_grace: Duration::from_secs(3),
            term_grace: Duration::from_secs(3),
        }
    }
}

impl CancelPolicy {
    #[cfg(test)]
    pub fn fast() -> Self {
        CancelPolicy {
            int_grace: Duration::from_millis(100),
            term_grace: Duration::from_millis(100),
        }
    }
}

#[derive(Debug)]
pub enum RunnerMsg {
    Spawned { command: String },
    Log(LogLine),
    Finished(ExitInfo),
    FailedToStart(String),
}

pub struct Runner {
    pid: i32,
    finished: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    killed: Arc<AtomicBool>,
    policy: CancelPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSpec {
    pub task_path: String,
    pub extra_args: Vec<String>,
}

pub fn tokenize_args(input: &str) -> anyhow::Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(active) if c == active => quote = None,
            Some(_) => current.push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    has_token = true;
                }
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                        has_token = true;
                    }
                }
                c if c.is_whitespace() => {
                    if has_token {
                        args.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                }
                c => {
                    current.push(c);
                    has_token = true;
                }
            },
        }
    }

    if quote.is_some() {
        anyhow::bail!("unterminated quote");
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

const SAFE_SHELL_CHARS: &str =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_./:=@%+,^~-";

pub fn shell_quote(value: &str) -> String {
    if value.chars().all(|c| SAFE_SHELL_CHARS.contains(c)) {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn render_command(entry: &EntryPoint, spec: &RunSpec) -> String {
    let mut parts = vec![entry.label()];
    parts.push(shell_quote(&spec.task_path));
    parts.extend(spec.extra_args.iter().map(|arg| shell_quote(arg)));
    parts.join(" ")
}

pub fn build_command(project: &Project, spec: &RunSpec) -> Command {
    let (program, prefix) = project.entry.program();
    let mut command = Command::new(program);
    command
        .current_dir(&project.root)
        .args(prefix)
        .arg(&spec.task_path)
        .args(&spec.extra_args);
    reset_signal_mask(&mut command);
    command
}

pub fn reset_signal_mask(command: &mut Command) {
    unsafe {
        command.pre_exec(|| {
            let empty = nix::sys::signal::SigSet::empty();
            let _ = nix::sys::signal::pthread_sigmask(
                nix::sys::signal::SigmaskHow::SIG_SETMASK,
                Some(&empty),
                None,
            );
            Ok(())
        });
    }
}

fn signal_group(pid: i32, signal: Signal) {
    if pid > 0 {
        let _ = killpg(Pid::from_raw(pid), signal);
    }
}

pub fn read_lines(mut reader: impl Read, stream: LogStream, tx: &SyncSender<RunnerMsg>) {
    let mut chunk = [0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut skip_lf = false;

    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let mut index = 0;
        while index < read {
            let byte = chunk[index];
            if byte == b'\n' || byte == b'\r' {
                let mut replace = byte == b'\r';
                if byte == b'\r' {
                    if index + 1 < read && chunk[index + 1] == b'\n' {
                        index += 1;
                        replace = false;
                    } else if index + 1 == read {
                        skip_lf = true;
                    }
                }
                if !emit(&mut pending, truncated, replace, stream, tx) {
                    return;
                }
                truncated = false;
            } else if !(skip_lf && byte == b'\n') {
                if pending.len() < MAX_LINE_BYTES {
                    pending.push(byte);
                } else {
                    truncated = true;
                }
            }
            if byte != b'\r' {
                skip_lf = false;
            }
            index += 1;
        }
    }

    let _ = emit(&mut pending, truncated, false, stream, tx);
}

fn emit(
    pending: &mut Vec<u8>,
    truncated: bool,
    replace: bool,
    stream: LogStream,
    tx: &SyncSender<RunnerMsg>,
) -> bool {
    if pending.is_empty() && !truncated {
        return true;
    }
    let mut bytes = std::mem::take(pending);
    if truncated {
        bytes.extend_from_slice("… [truncated]".as_bytes());
    }
    tx.send(RunnerMsg::Log(LogLine {
        stream,
        bytes,
        replace,
    }))
    .is_ok()
}

impl Runner {
    pub fn cancel(&self) {
        if self.finished.load(Ordering::SeqCst) {
            return;
        }
        if self.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        signal_group(self.pid, Signal::SIGINT);

        let pid = self.pid;
        let finished = Arc::clone(&self.finished);
        let killed = Arc::clone(&self.killed);
        let policy = self.policy;
        thread::spawn(move || {
            thread::sleep(policy.int_grace);
            if finished.load(Ordering::SeqCst) {
                return;
            }
            signal_group(pid, Signal::SIGTERM);
            thread::sleep(policy.term_grace);
            if !finished.load(Ordering::SeqCst) {
                killed.store(true, Ordering::SeqCst);
                signal_group(pid, Signal::SIGKILL);
            }
        });
    }

    pub fn force_kill(&self) {
        if self.finished.load(Ordering::SeqCst) {
            return;
        }
        self.killed.store(true, Ordering::SeqCst);
        signal_group(self.pid, Signal::SIGKILL);
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    pub fn spawn(
        project: &Project,
        spec: &RunSpec,
        policy: CancelPolicy,
    ) -> anyhow::Result<(Runner, Receiver<RunnerMsg>)> {
        let (tx, rx) = sync_channel(RUNNER_CHANNEL_CAPACITY);
        let mut command = build_command(project, spec);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = tx.send(RunnerMsg::FailedToStart(format!(
                    "failed to start {}: {error}",
                    render_command(&project.entry, spec)
                )));
                return Ok((
                    Runner {
                        pid: 0,
                        finished: Arc::new(AtomicBool::new(true)),
                        cancelled: Arc::new(AtomicBool::new(false)),
                        killed: Arc::new(AtomicBool::new(false)),
                        policy,
                    },
                    rx,
                ));
            }
        };

        let pid = child.id() as i32;
        let _ = tx.send(RunnerMsg::Spawned {
            command: render_command(&project.entry, spec),
        });

        let finished = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let killed = Arc::new(AtomicBool::new(false));

        let readers_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut reader_count = 0usize;
        if let Some(stdout) = child.stdout.take() {
            let tx = tx.clone();
            let done = Arc::clone(&readers_done);
            reader_count += 1;
            thread::spawn(move || {
                read_lines(stdout, LogStream::Stdout, &tx);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let tx = tx.clone();
            let done = Arc::clone(&readers_done);
            reader_count += 1;
            thread::spawn(move || {
                read_lines(stderr, LogStream::Stderr, &tx);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }

        let wait_tx = tx.clone();
        let wait_finished = Arc::clone(&finished);
        let wait_cancelled = Arc::clone(&cancelled);
        let wait_killed = Arc::clone(&killed);
        thread::spawn(move || {
            let status = child.wait();
            wait_finished.store(true, Ordering::SeqCst);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            while readers_done.load(Ordering::SeqCst) < reader_count
                && std::time::Instant::now() < deadline
            {
                thread::sleep(std::time::Duration::from_millis(25));
            }
            let exit = match status {
                Ok(status) => ExitInfo {
                    code: status.code(),
                    signal: status.signal(),
                    cancelled: wait_cancelled.load(Ordering::SeqCst),
                    killed: wait_killed.load(Ordering::SeqCst),
                },
                Err(_) => ExitInfo {
                    code: None,
                    signal: None,
                    cancelled: wait_cancelled.load(Ordering::SeqCst),
                    killed: wait_killed.load(Ordering::SeqCst),
                },
            };
            let _ = wait_tx.send(RunnerMsg::Finished(exit));
        });

        Ok((
            Runner {
                pid,
                finished,
                cancelled,
                killed,
                policy,
            },
            rx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let spec = RunSpec {
            task_path: "run".into(),
            extra_args: vec!["-Pmsg=two words".into()],
        };
        assert_eq!(
            render_command(&entry, &spec),
            "sh ./gradlew run '-Pmsg=two words'"
        );
    }
}

#[cfg(test)]
mod run_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn shim(dir: &TempDir, body: &str) -> Project {
        let path = dir.path().join("gradle");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Project {
            root: dir.path().to_path_buf(),
            entry: EntryPoint::OnPath(path),
        }
    }

    fn run(project: &Project) -> Vec<RunnerMsg> {
        let spec = RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        let (runner, rx) = Runner::spawn(project, &spec, CancelPolicy::fast()).unwrap();
        let mut msgs = Vec::new();
        for msg in rx {
            msgs.push(msg);
        }
        drop(runner);
        msgs
    }

    fn text(msgs: &[RunnerMsg], stream: LogStream) -> Vec<String> {
        msgs.iter()
            .filter_map(|m| match m {
                RunnerMsg::Log(l) if l.stream == stream => {
                    Some(String::from_utf8_lossy(&l.bytes).to_string())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn streams_stdout_and_stderr_then_finishes() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "echo hello\necho oops >&2\necho bye\nexit 7");
        let msgs = run(&project);
        assert_eq!(text(&msgs, LogStream::Stdout), vec!["hello", "bye"]);
        assert_eq!(text(&msgs, LogStream::Stderr), vec!["oops"]);
        let finished = msgs
            .iter()
            .find_map(|m| match m {
                RunnerMsg::Finished(e) => Some(*e),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            finished,
            ExitInfo {
                code: Some(7),
                signal: None,
                cancelled: false,
                killed: false
            }
        );
    }

    #[test]
    fn build_command_runs_in_the_project_root() {
        let project = Project {
            root: std::path::PathBuf::from("/tmp/proj"),
            entry: EntryPoint::Wrapper(std::path::PathBuf::from("/tmp/proj/gradlew")),
        };
        let spec = RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        assert_eq!(
            build_command(&project, &spec).get_current_dir(),
            Some(std::path::Path::new("/tmp/proj"))
        );
    }

    #[test]
    fn emits_the_exact_command_before_output() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "echo hi");
        let msgs = run(&project);
        match &msgs[0] {
            RunnerMsg::Spawned { command } => {
                assert!(
                    command.starts_with(&project.entry.label()),
                    "got: {command}"
                );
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
        assert!(
            lines[0].contains("\u{1b}[31mred\u{1b}[0m"),
            "got: {lines:?}"
        );
    }

    #[test]
    fn truncates_oversized_lines() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "head -c 40000 /dev/zero | tr '\\0' x; echo");
        let msgs = run(&project);
        let line = &text(&msgs, LogStream::Stdout)[0];
        assert!(line.len() <= MAX_LINE_BYTES + 32, "len {}", line.len());
        assert!(
            line.ends_with("[truncated]"),
            "got tail {:?}",
            &line[line.len() - 20..]
        );
    }

    #[test]
    fn split_utf8_across_writes_is_intact() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, r"printf 'caf\303'; sleep 0.02; printf '\251\n'");
        let msgs = run(&project);
        assert_eq!(text(&msgs, LogStream::Stdout), vec!["café"]);
    }

    #[test]
    fn children_start_with_an_unblocked_signal_mask() {
        use nix::sys::signal::{SigSet, SigmaskHow, Signal, pthread_sigmask};
        let set = SigSet::from_iter([Signal::SIGINT]);
        pthread_sigmask(SigmaskHow::SIG_BLOCK, Some(&set), None).unwrap();
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "kill -INT $$; echo alive");
        let spec = RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        let (_runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::fast()).unwrap();
        let exit = rx
            .iter()
            .find_map(|m| match m {
                RunnerMsg::Finished(e) => Some(e),
                _ => None,
            })
            .unwrap();
        pthread_sigmask(SigmaskHow::SIG_UNBLOCK, Some(&set), None).unwrap();
        assert_eq!(exit.signal, Some(2), "child inherited a blocked SIGINT");
    }

    #[test]
    fn progress_without_newlines_arrives_live() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, r"printf '10%%\r20%%\r'; sleep 3; echo done");
        let spec = RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        let (_runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::fast()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_millis(700);
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                Ok(RunnerMsg::Log(line)) => {
                    assert_eq!(String::from_utf8_lossy(&line.bytes), "10%");
                    return;
                }
                Ok(_) => continue,
                Err(error) => panic!("progress did not arrive before EOF: {error}"),
            }
        }
    }

    #[test]
    fn finished_arrives_when_a_grandchild_holds_the_pipes() {
        let dir = TempDir::new().unwrap();
        let project = shim(&dir, "(sleep 5) & echo done");
        let spec = RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        let (_runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::fast()).unwrap();
        let started = std::time::Instant::now();
        for msg in rx {
            if matches!(msg, RunnerMsg::Finished(_)) {
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "took {:?}",
                    started.elapsed()
                );
                return;
            }
        }
        panic!("no finished message");
    }

    #[test]
    fn reports_spawn_failure() {
        let dir = TempDir::new().unwrap();
        let project = Project {
            root: dir.path().to_path_buf(),
            entry: EntryPoint::OnPath("/nonexistent/gradle".into()),
        };
        let spec = RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        let (_runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::fast()).unwrap();
        let msgs: Vec<_> = rx.iter().collect();
        assert!(matches!(&msgs[0], RunnerMsg::FailedToStart(_)));
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use tempfile::TempDir;

    fn shim(dir: &TempDir, body: &str) -> Project {
        let path = dir.path().join("gradle");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Project {
            root: dir.path().to_path_buf(),
            entry: EntryPoint::OnPath(path),
        }
    }

    fn start(project: &Project) -> (Runner, std::sync::mpsc::Receiver<RunnerMsg>) {
        let spec = RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        Runner::spawn(project, &spec, CancelPolicy::fast()).unwrap()
    }

    fn finished(rx: &std::sync::mpsc::Receiver<RunnerMsg>) -> ExitInfo {
        for msg in rx {
            if let RunnerMsg::Finished(e) = msg {
                return e;
            }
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
        let project = shim(&dir, "trap '' INT TERM\nwhile true; do sleep 1; done");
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
