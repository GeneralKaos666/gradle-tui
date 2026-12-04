mod app;
mod cache;
mod gradle;
mod input;
mod model;
mod ui;

use std::io::Stdout;
use std::path::PathBuf;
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
use crate::gradle::discovery::{DiscoveryOutput, discover};
use crate::gradle::project::find_project;
use crate::gradle::runner::{CancelPolicy, Runner, RunnerMsg};
use crate::input::map_key;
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

pub fn parse_args(args: Vec<String>) -> Result<Invocation> {
    let mut start = None;
    for arg in args.into_iter().skip(1) {
        match arg.as_str() {
            "--help" | "-h" => return Ok(Invocation::Help),
            "--version" | "-V" => return Ok(Invocation::Version),
            value if value.starts_with('-') => {
                bail!("unknown argument: {value}\n\n{USAGE}")
            }
            value => {
                if start.is_some() {
                    bail!("unexpected extra path: {value}");
                }
                start = Some(PathBuf::from(value));
            }
        }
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

fn spawn_signal_thread(set: SigSet) {
    thread::spawn(move || {
        let signal = set.wait().unwrap_or(Signal::SIGTERM);
        restore_terminal();
        std::process::exit(128 + signal as i32);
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
            return false;
        }
        match rx.recv_timeout(remaining) {
            Ok(RunnerMsg::Finished(_)) => return true,
            Ok(_) => continue,
            Err(_) => return false,
        }
    }
}

enum AppEvent {
    Key(KeyEvent),
    Resize,
}

struct TerminalGuard {
    restore: fn(),
}

impl TerminalGuard {
    fn new(restore: fn()) -> TerminalGuard {
        TerminalGuard { restore }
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
                    Ok(Event::Key(key)) => {
                        if tx.send(AppEvent::Key(key)).is_err() {
                            break;
                        }
                    }
                    Ok(Event::Resize(_, _)) => {
                        if tx.send(AppEvent::Resize).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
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
    tx: Sender<anyhow::Result<DiscoveryOutput>>,
) {
    thread::spawn(move || {
        if !force && let Some(list) = cache.load(&project.root, &project.entry) {
            let _ = tx.send(Ok(DiscoveryOutput {
                list,
                warning: None,
            }));
            return;
        }
        let result = discover(&project);
        if let Ok(output) = &result {
            let _ = cache.store_with_warning(
                &project.root,
                &project.entry,
                &output.list,
                output.warning.clone(),
            );
        }
        let _ = tx.send(result);
    });
}

fn main() -> Result<()> {
    match parse_args(std::env::args().collect())? {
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

fn run_tui(start: PathBuf) -> Result<()> {
    let path_env = std::env::var_os("PATH");
    let cache = Cache::user();
    let mut project = find_project(&start, path_env.as_deref()).ok();
    let mut app = App::new();
    app.project = project.clone();
    app.state = State::Discovering;

    let signal_set = block_termination_signals().context("blocking termination signals")?;
    install_panic_hook();
    let mut terminal = setup_terminal()?;
    let _guard = TerminalGuard::new(restore_terminal);
    spawn_signal_thread(signal_set);

    let (input_tx, input_rx) = channel();
    spawn_input_thread(input_tx);

    let (disc_tx, disc_rx) = channel();
    app.started = Some(std::time::Instant::now());
    match &project {
        Some(found) => spawn_discovery(found.clone(), cache.clone(), false, disc_tx.clone()),
        None => app.handle_discovery(Err(anyhow::anyhow!(
            "no settings.gradle, settings.gradle.kts, build.gradle, or build.gradle.kts found in {} or any parent",
            start.display()
        ))),
    }

    let mut runner: Option<Runner> = None;
    let mut runner_rx: Option<Receiver<RunnerMsg>> = None;

    let outcome: Result<()> = (|| {
        loop {
            if app.refresh_requested {
                app.refresh_requested = false;
                if project.is_none() {
                    project = find_project(&start, path_env.as_deref()).ok();
                    app.project = project.clone();
                }
                match &project {
                    Some(found) => {
                        app.started = Some(std::time::Instant::now());
                        spawn_discovery(found.clone(), cache.clone(), true, disc_tx.clone())
                    }
                    None => app.handle_discovery(Err(anyhow::anyhow!(
                        "no gradle project found in {} or any parent",
                        start.display()
                    ))),
                }
            }

            for result in disc_rx.try_iter() {
                app.handle_discovery(result);
            }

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
                Ok(AppEvent::Resize) => app.on_resize(),
                Ok(AppEvent::Key(key)) => {
                    let mode = app.mode();
                    if let Some(action) = map_key(key, mode)
                        && matches!(app.apply(action), Control::Quit)
                    {
                        if let (Some(active), Some(rx)) = (&runner, &runner_rx) {
                            let _ = shutdown_runner(active, rx, Duration::from_secs(8));
                        }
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

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RESTORES: AtomicUsize = AtomicUsize::new(0);

    fn marker() {
        RESTORES.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn terminal_guard_restores_on_drop() {
        RESTORES.store(0, Ordering::SeqCst);
        {
            let _guard = TerminalGuard::new(marker);
        }
        assert_eq!(RESTORES.load(Ordering::SeqCst), 1);
    }
    use crate::gradle::project::EntryPoint;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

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
