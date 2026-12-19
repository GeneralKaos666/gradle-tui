mod app;
mod cache;
mod gradle;
mod input;
mod insight;
mod model;
mod ui;
mod usage;

use std::io::Stdout;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyEvent};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, Control, State};
use crate::cache::Cache;
use crate::gradle::discovery::{DiscoveryOutput, discover_cancellable};
use crate::gradle::project::find_project;
use crate::gradle::runner::{CancelPolicy, Runner, RunnerMsg};
use crate::input::map_key;
use crate::usage::UsageStore;
use nix::sys::signal::{SigSet, SigmaskHow, Signal, pthread_sigmask};

const USAGE: &str = "gradle-tui [PATH]

Run Gradle tasks from a terminal UI. PATH defaults to the current directory.

  / search   enter run   a args   c cancel   r rerun   ? help   q quit";

#[derive(Debug, PartialEq, Eq)]
pub enum Invocation {
    Run { start: PathBuf },
    Help,
    Version,
}

pub fn parse_args(args: Vec<std::ffi::OsString>) -> Result<Invocation> {
    let mut start = None;
    let mut end_of_options = false;
    for arg in args.into_iter().skip(1) {
        if !end_of_options {
            match arg.to_str() {
                Some("--help") | Some("-h") => return Ok(Invocation::Help),
                Some("--version") | Some("-V") => return Ok(Invocation::Version),
                Some("--") => {
                    end_of_options = true;
                    continue;
                }
                Some(value) if value.starts_with('-') => {
                    bail!("unknown argument: {value}\n\n{USAGE}")
                }
                _ => {}
            }
        }
        if start.is_some() {
            bail!("unexpected extra path: {}", arg.to_string_lossy());
        }
        start = Some(PathBuf::from(arg));
    }
    let start = match start {
        Some(path) => path,
        None => std::env::current_dir().context("resolving the current directory")?,
    };
    Ok(Invocation::Run { start })
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    if let Err(error) = execute!(stdout, EnterAlternateScreen, Hide) {
        restore_terminal();
        return Err(error.into());
    }
    match Terminal::new(CrosstermBackend::new(stdout)) {
        Ok(terminal) => Ok(terminal),
        Err(error) => {
            restore_terminal();
            Err(error.into())
        }
    }
}

fn block_termination_signals() -> Result<SigSet> {
    let set = SigSet::from_iter([Signal::SIGHUP, Signal::SIGTERM, Signal::SIGINT]);
    pthread_sigmask(SigmaskHow::SIG_BLOCK, Some(&set), None)?;
    Ok(set)
}

fn spawn_signal_thread(set: SigSet, tx: Sender<i32>) {
    thread::spawn(move || {
        let signal = set.wait().unwrap_or(Signal::SIGTERM) as i32;
        if tx.send(signal).is_err() {
            return;
        }
        thread::sleep(Duration::from_secs(15));
        restore_terminal();
        std::process::exit(128 + signal);
    });
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(std::io::stdout(), LeaveAlternateScreen, Show);
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            restore_terminal();
        }
        previous(info);
    }));
}

fn shutdown_runner(runner: &Runner, rx: &Receiver<RunnerMsg>, grace: Duration) -> bool {
    runner.cancel();
    let deadline = std::time::Instant::now() + grace;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            runner.force_kill();
            return false;
        }
        match rx.recv_timeout(remaining) {
            Ok(RunnerMsg::Finished(_)) => return true,
            Ok(_) => continue,
            Err(_) => {
                runner.force_kill();
                return false;
            }
        }
    }
}

#[derive(Debug)]
enum AppEvent {
    Key(KeyEvent),
    Resize(u16, u16),
}

fn translate_event(event: Event) -> Option<AppEvent> {
    match event {
        Event::Key(key) => Some(AppEvent::Key(key)),
        Event::Resize(cols, rows) => Some(AppEvent::Resize(cols, rows)),
        _ => None,
    }
}

struct TerminalGuard {
    restore: Box<dyn FnMut()>,
}

impl TerminalGuard {
    fn new(restore: impl FnMut() + 'static) -> TerminalGuard {
        TerminalGuard {
            restore: Box::new(restore),
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        (self.restore)();
    }
}

fn spawn_input_thread(tx: Sender<AppEvent>) {
    thread::spawn(move || {
        loop {
            match event::poll(Duration::from_millis(100)) {
                Ok(true) => match event::read() {
                    Ok(event) => {
                        if let Some(event) = translate_event(event)
                            && tx.send(event).is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Ok(false) => {}
                Err(_) => break,
            }
        }
    });
}

fn spawn_discovery(
    project: gradle::project::Project,
    cache: Cache,
    force: bool,
    id: u64,
    cancel: Arc<AtomicBool>,
    tx: Sender<(u64, anyhow::Result<DiscoveryOutput>)>,
) {
    thread::spawn(move || {
        if !force
            && let Some((list, warning)) = cache.load_with_warning(&project.root, &project.entry)
        {
            let _ = tx.send((id, Ok(DiscoveryOutput { list, warning })));
            return;
        }
        let result = discover_cancellable(&project, Some(&cancel));
        if let Ok(output) = &result {
            let _ = cache.store_with_warning(
                &project.root,
                &project.entry,
                &output.list,
                output.warning.clone(),
            );
        }
        let _ = tx.send((id, result));
    });
}

fn main() -> Result<()> {
    match parse_args(std::env::args_os().collect())? {
        Invocation::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Invocation::Version => {
            println!("gradle-tui {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Invocation::Run { start } => run_tui(start),
    }
}

struct Discovery {
    cache: Cache,
    tx: Sender<(u64, anyhow::Result<DiscoveryOutput>)>,
    rx: Receiver<(u64, anyhow::Result<DiscoveryOutput>)>,
    next_id: u64,
    current_id: u64,
    cancel: Option<Arc<AtomicBool>>,
    discard: bool,
}

impl Discovery {
    fn new(cache: Cache) -> Discovery {
        let (tx, rx) = channel();
        Discovery {
            cache,
            tx,
            rx,
            next_id: 0,
            current_id: 0,
            cancel: None,
            discard: false,
        }
    }

    fn begin(&mut self, found: &gradle::project::Project, force: bool) {
        self.next_id = self.next_id.wrapping_add(1);
        self.current_id = self.next_id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.discard = false;
        spawn_discovery(
            found.clone(),
            self.cache.clone(),
            force,
            self.current_id,
            cancel,
            self.tx.clone(),
        );
    }

    fn cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        self.discard = true;
    }

    fn drain(&mut self, app: &mut App) {
        let results: Vec<(u64, anyhow::Result<DiscoveryOutput>)> = self.rx.try_iter().collect();
        for (id, result) in results {
            if id != self.current_id {
                continue;
            }
            self.cancel = None;
            if self.discard {
                self.discard = false;
            } else {
                app.handle_discovery(result);
            }
        }
    }

    fn stop(&mut self, grace: Duration) -> bool {
        let Some(cancel) = &self.cancel else {
            return true;
        };
        cancel.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + grace;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match self.rx.recv_timeout(remaining) {
                Ok((result_id, _)) if result_id == self.current_id => return true,
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    }
}

fn run_tui(start: PathBuf) -> Result<()> {
    let path_env = std::env::var_os("PATH");
    let cache = Cache::user();
    let usage_store = UsageStore::new(cache.base().to_path_buf());
    let mut project = find_project(&start, path_env.as_deref());
    let mut app = App::new();
    app.attach_usage_store(usage_store);
    app.project = project.as_ref().ok().cloned();
    if let Ok(found) = &project {
        app.load_usage(&found.root);
    }
    app.state = State::Discovering;

    let signal_set = block_termination_signals().context("blocking termination signals")?;
    install_panic_hook();
    let mut terminal = setup_terminal()?;
    let _guard = TerminalGuard::new(restore_terminal);

    let (signal_tx, signal_rx) = channel();
    spawn_signal_thread(signal_set, signal_tx);

    let (input_tx, input_rx) = channel();
    spawn_input_thread(input_tx);

    let mut discovery = Discovery::new(cache);

    app.started = Some(std::time::Instant::now());
    match project.as_ref() {
        Ok(found) => discovery.begin(found, false),
        Err(error) => app.handle_discovery(Err(anyhow::anyhow!("{error:#}"))),
    }

    let mut runner: Option<Runner> = None;
    let mut runner_rx: Option<Receiver<RunnerMsg>> = None;
    let mut exit_signal: Option<i32> = None;

    let outcome: Result<()> = (|| {
        loop {
            if let Ok(signal) = signal_rx.try_recv() {
                exit_signal = Some(128 + signal);
                break;
            }

            if app.refresh_requested {
                app.refresh_requested = false;
                match find_project(&start, path_env.as_deref()) {
                    Ok(found) => {
                        let root_changed = app
                            .project
                            .as_ref()
                            .is_none_or(|current| current.root != found.root);
                        if root_changed {
                            app.reset_for_project_change();
                            app.project = Some(found.clone());
                            app.load_usage(&found.root);
                        } else {
                            app.project = Some(found.clone());
                        }
                        project = Ok(found.clone());
                        app.started = Some(std::time::Instant::now());
                        discovery.begin(&found, true);
                    }
                    Err(error) => {
                        let text = format!("{error:#}");
                        project = Err(error);
                        app.handle_discovery(Err(anyhow::anyhow!("{text}")));
                    }
                }
            }

            if app.cancel_discovery_requested {
                app.cancel_discovery_requested = false;
                discovery.cancel();
                app.state = State::Browsing;
                app.notice = Some("task discovery cancelled — press R to retry".to_string());
            }

            discovery.drain(&mut app);

            if let Some(rx) = &runner_rx {
                let mut finished = false;
                for msg in rx.try_iter() {
                    finished |= matches!(msg, RunnerMsg::Finished(_));
                    app.handle_runner_msg(msg);
                }
                if finished {
                    runner = None;
                    runner_rx = None;
                }
            }

            if matches!(app.state, State::Cancelling)
                && let Some(active) = &runner
            {
                active.cancel();
            }

            if let Some(spec) = app.take_pending_run() {
                if runner.is_some() {
                    app.handle_runner_msg(RunnerMsg::FailedToStart(
                        "a build is already running".to_string(),
                    ));
                } else {
                    match &app.project {
                        Some(found) => match Runner::spawn(found, &spec, CancelPolicy::default()) {
                            Ok((spawned, rx)) if spawned.pid() > 0 => {
                                runner = Some(spawned);
                                runner_rx = Some(rx);
                            }
                            Ok((_spawned, rx)) => {
                                for msg in rx {
                                    app.handle_runner_msg(msg);
                                }
                            }
                            Err(error) => {
                                app.handle_runner_msg(RunnerMsg::FailedToStart(error.to_string()))
                            }
                        },
                        None => app.handle_runner_msg(RunnerMsg::FailedToStart(
                            "no gradle project loaded".to_string(),
                        )),
                    }
                }
            }

            terminal.draw(|frame| ui::draw(frame, &app))?;

            match input_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(AppEvent::Resize(width, height)) => app.on_resize(width, height),
                Ok(AppEvent::Key(key)) => {
                    let mode = app.mode();
                    if let Some(action) = map_key(key, mode)
                        && matches!(app.apply(action), Control::Quit)
                    {
                        if let (Some(active), Some(rx)) = (&runner, &runner_rx) {
                            let _ = shutdown_runner(active, rx, Duration::from_secs(8));
                        }
                        runner = None;
                        runner_rx = None;
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if app.is_running() || matches!(app.state, State::Discovering) {
                        app.spinner = app.spinner.wrapping_add(1);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(())
    })();

    if exit_signal.is_none()
        && let Ok(signal) = signal_rx.try_recv()
    {
        exit_signal = Some(128 + signal);
    }

    if let (Some(active), Some(rx)) = (runner.as_ref(), runner_rx.as_ref()) {
        let _ = shutdown_runner(active, rx, Duration::from_secs(8));
    }
    let _ = discovery.stop(Duration::from_secs(2));

    if let Some(code) = exit_signal {
        restore_terminal();
        std::process::exit(code);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::project::EntryPoint;
    use crate::model::TaskList;
    use std::cell::Cell;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::rc::Rc;
    use tempfile::TempDir;

    #[test]
    fn parse_args_accepts_a_dash_prefixed_path_after_the_separator() {
        let invocation =
            parse_args(vec!["gradle-tui".into(), "--".into(), "-proj".into()]).unwrap();
        assert_eq!(
            invocation,
            Invocation::Run {
                start: PathBuf::from("-proj")
            }
        );
    }

    #[test]
    fn parse_args_accepts_a_non_utf8_path() {
        use std::os::unix::ffi::OsStringExt;

        let path = std::ffi::OsString::from_vec(vec![b'n', 0xff, b'x']);
        let invocation = parse_args(vec!["gradle-tui".into(), path.clone()]).unwrap();
        assert_eq!(
            invocation,
            Invocation::Run {
                start: PathBuf::from(path)
            }
        );
    }

    #[test]
    fn terminal_guard_restores_on_drop() {
        let restores = Rc::new(Cell::new(0));
        let counter = Rc::clone(&restores);
        {
            let _guard = TerminalGuard::new(move || counter.set(counter.get() + 1));
        }
        assert_eq!(restores.get(), 1);
    }

    #[test]
    fn resize_event_carries_dimensions() {
        match translate_event(Event::Resize(80, 24)).expect("resize maps to an app event") {
            AppEvent::Resize(cols, rows) => assert_eq!((cols, rows), (80, 24)),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn cached_discovery_replays_the_stored_warning() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(&root).unwrap();
        let cache = Cache::new(dir.path().join("cache"));
        let project = gradle::project::Project {
            root: root.clone(),
            entry: EntryPoint::OnPath(dir.path().join("gradle")),
        };
        let list = TaskList::from_json(
            br#"{"schema":1,"root":"/p","tasks":[
              {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false}]}"#,
        )
        .unwrap();
        cache
            .store_with_warning(&root, &project.entry, &list, Some("fell back".to_string()))
            .unwrap();

        let (tx, rx) = channel();
        spawn_discovery(
            project,
            cache,
            false,
            7,
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        let (id, output) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(id, 7);
        let output = output.unwrap();
        assert_eq!(output.list.tasks.len(), 1);
        assert_eq!(output.warning.as_deref(), Some("fell back"));
    }

    #[test]
    fn shutdown_force_kills_a_stubborn_build() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("gradle");
        fs::write(
            &path,
            "#!/bin/sh\ntrap '' INT TERM\nwhile true; do sleep 1; done\n",
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let project = gradle::project::Project {
            root: dir.path().to_path_buf(),
            entry: EntryPoint::OnPath(path),
        };
        let spec = gradle::runner::RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        let (runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::default()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let started = std::time::Instant::now();
        assert!(!shutdown_runner(&runner, &rx, Duration::from_millis(500)));
        let exit = rx
            .iter()
            .find_map(|msg| match msg {
                RunnerMsg::Finished(exit) => Some(exit),
                _ => None,
            })
            .expect("finished");
        assert!(exit.killed);
        assert_eq!(exit.signal, Some(9));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn shutdown_cancels_a_running_build() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("gradle");
        fs::write(&path, "#!/bin/sh\ntrap 'exit 130' INT\nsleep 10\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let project = gradle::project::Project {
            root: dir.path().to_path_buf(),
            entry: EntryPoint::OnPath(path),
        };
        let spec = gradle::runner::RunSpec {
            task_path: "build".into(),
            extra_args: vec![],
        };
        let (runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::fast()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let started = std::time::Instant::now();
        assert!(shutdown_runner(&runner, &rx, Duration::from_secs(5)));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
