use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::gradle::discovery::DiscoveryOutput;
use crate::gradle::project::Project;
use crate::gradle::runner::{RunSpec, RunnerMsg, tokenize_args};
use crate::input::{Action, InputMode};
use crate::insight::BuildInsight;
use crate::model::{ExitInfo, Task, TaskList};
use crate::ui::log::LogBuffer;
use crate::usage::{Usage, UsageStore};

pub const LOG_CAPACITY: usize = 10_000;
pub const RECENT_LIMIT: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Booting,
    Discovering,
    Browsing,
    Running,
    Cancelling,
    Failed(Failure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub title: String,
    pub body: String,
    pub hint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Tasks,
    Log,
}

struct ViewRow {
    index: usize,
    section: String,
}

struct FilterCache {
    query: String,
    show_internal: bool,
    tasks_len: usize,
    rows: Vec<ViewRow>,
}

pub struct App {
    pub state: State,
    pub project: Option<Project>,
    pub tasks: TaskList,
    pub filter: String,
    pub filter_active: bool,
    pub selected: usize,
    pub show_internal: bool,
    pub focus: Focus,
    pub log: LogBuffer,
    pub run: Option<RunSpec>,
    pub pending_run: Option<RunSpec>,
    pub last_run: Option<RunSpec>,
    pub args_input: Option<String>,
    pub pending_args: Vec<String>,
    pub command: Option<String>,
    pub started: Option<Instant>,
    pub exit: Option<ExitInfo>,
    pub help: bool,
    pub spinner: usize,
    pub notice: Option<String>,
    pub quit_armed_at: Option<Instant>,
    pub refresh_requested: bool,
    pub cancel_discovery_requested: bool,
    pub args_dirty: bool,
    pub usage: Usage,
    pub insight: BuildInsight,
    pub duration: Option<Duration>,
    usage_store: Option<UsageStore>,
    filter_cache: RefCell<Option<FilterCache>>,
}

impl App {
    pub fn new() -> App {
        App {
            state: State::Booting,
            project: None,
            tasks: TaskList::default(),
            filter: String::new(),
            filter_active: false,
            selected: 0,
            show_internal: false,
            focus: Focus::Tasks,
            log: LogBuffer::new(LOG_CAPACITY),
            run: None,
            pending_run: None,
            last_run: None,
            args_input: None,
            pending_args: Vec::new(),
            command: None,
            started: None,
            exit: None,
            help: false,
            spinner: 0,
            notice: None,
            quit_armed_at: None,
            refresh_requested: false,
            cancel_discovery_requested: false,
            args_dirty: false,
            usage: Usage::default(),
            insight: BuildInsight::default(),
            duration: None,
            usage_store: None,
            filter_cache: RefCell::new(None),
        }
    }

    pub fn attach_usage_store(&mut self, store: UsageStore) {
        self.usage_store = Some(store);
    }

    pub fn load_usage(&mut self, root: &Path) {
        self.usage = match &self.usage_store {
            Some(store) => store.load(root),
            None => Usage::default(),
        };
        self.invalidate_filter();
    }

    pub fn reset_for_project_change(&mut self) {
        self.tasks = TaskList::default();
        self.selected = 0;
        self.invalidate_filter();
    }

    pub fn record_task_run(&mut self, path: &str, now: u64) {
        let previous = self.selected_path();
        self.usage.record(path, now);
        self.save_usage();
        self.invalidate_filter();
        self.restore_selection(previous.as_deref());
    }

    fn save_usage(&self) {
        if let (Some(store), Some(project)) = (&self.usage_store, &self.project) {
            let _ = store.store(&project.root, &self.usage);
        }
    }

    fn prune_usage(&mut self) {
        if self.usage.retain_paths(&self.tasks) {
            self.save_usage();
            self.invalidate_filter();
        }
    }

    fn toggle_selected_pin(&mut self) {
        let previous = self.selected_path();
        if let Some(path) = &previous {
            self.usage.toggle_pin(path);
            self.save_usage();
            self.invalidate_filter();
        }
        self.restore_selection(previous.as_deref());
    }

    pub fn on_resize(&mut self, width: u16, height: u16) {
        if width == 0 || height == 0 {
            return;
        }
        self.clamp_selection();
    }

    pub fn preview_command(&self) -> Option<String> {
        let project = self.project.as_ref()?;
        let tasks = self.filtered();
        let task = tasks.get(self.selected)?;
        Some(crate::gradle::runner::render_command(
            &project.entry,
            &RunSpec {
                task_path: task.path.clone(),
                extra_args: self.pending_args.clone(),
            },
        ))
    }

    fn build_rows(&self) -> Vec<ViewRow> {
        if !self.filter.trim().is_empty() {
            return self
                .tasks
                .filter_indices(&self.filter)
                .into_iter()
                .filter(|index| self.show_internal || !self.tasks.tasks[*index].internal)
                .map(|index| ViewRow {
                    index,
                    section: self.tasks.tasks[index].group_label().to_string(),
                })
                .collect();
        }
        let visible: Vec<usize> = (0..self.tasks.tasks.len())
            .filter(|index| self.show_internal || !self.tasks.tasks[*index].internal)
            .collect();
        let pinned: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|index| self.usage.is_pinned(&self.tasks.tasks[*index].path))
            .collect();
        let mut recent: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|index| {
                let path = &self.tasks.tasks[*index].path;
                !self.usage.is_pinned(path)
                    && self
                        .usage
                        .entry(path)
                        .is_some_and(|entry| entry.run_count > 0 && entry.last_run > 0)
            })
            .collect();
        recent.sort_by_key(|&index| {
            let last_run = self
                .usage
                .entry(&self.tasks.tasks[index].path)
                .map(|entry| entry.last_run)
                .unwrap_or(0);
            (std::cmp::Reverse(last_run), index)
        });
        recent.truncate(RECENT_LIMIT);
        let mut promoted = vec![false; self.tasks.tasks.len()];
        for &index in pinned.iter().chain(&recent) {
            promoted[index] = true;
        }
        let mut rows = Vec::with_capacity(visible.len());
        for &index in &pinned {
            rows.push(ViewRow {
                index,
                section: "Pinned".to_string(),
            });
        }
        for &index in &recent {
            rows.push(ViewRow {
                index,
                section: "Recent".to_string(),
            });
        }
        for &index in &visible {
            if promoted[index] {
                continue;
            }
            rows.push(ViewRow {
                index,
                section: self.tasks.tasks[index].group_label().to_string(),
            });
        }
        rows
    }

    fn ensure_filter_cache(&self) {
        let mut cache = self.filter_cache.borrow_mut();
        let fresh = matches!(
            cache.as_ref(),
            Some(cached)
                if cached.query == self.filter
                    && cached.show_internal == self.show_internal
                    && cached.tasks_len == self.tasks.tasks.len()
        );
        if fresh {
            return;
        }
        let rows = self.build_rows();
        *cache = Some(FilterCache {
            query: self.filter.clone(),
            show_internal: self.show_internal,
            tasks_len: self.tasks.tasks.len(),
            rows,
        });
    }

    pub fn filtered(&self) -> Vec<&Task> {
        self.ensure_filter_cache();
        let cache = self.filter_cache.borrow();
        cache
            .as_ref()
            .map(|cached| {
                cached
                    .rows
                    .iter()
                    .map(|row| &self.tasks.tasks[row.index])
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn display_rows(&self) -> Vec<(String, &Task)> {
        self.ensure_filter_cache();
        let cache = self.filter_cache.borrow();
        cache
            .as_ref()
            .map(|cached| {
                cached
                    .rows
                    .iter()
                    .map(|row| (row.section.clone(), &self.tasks.tasks[row.index]))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn invalidate_filter(&self) {
        *self.filter_cache.borrow_mut() = None;
    }

    fn restore_selection(&mut self, path: Option<&str>) {
        self.selected = path
            .and_then(|path| self.filtered().iter().position(|task| task.path == path))
            .unwrap_or(0);
    }

    pub fn mode(&self) -> InputMode {
        if self.help {
            InputMode::Help
        } else if self.args_input.is_some() {
            InputMode::Args
        } else if self.filter_active {
            InputMode::Filter
        } else {
            InputMode::Normal
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running | State::Cancelling)
    }

    fn clamp_selection(&mut self) {
        let max = self.filtered().len().saturating_sub(1);
        self.selected = self.selected.min(max);
    }

    fn selected_path(&self) -> Option<String> {
        self.filtered()
            .get(self.selected)
            .map(|task| task.path.clone())
    }

    fn run_refusal(&self) -> Option<&'static str> {
        match self.state {
            State::Browsing => None,
            State::Running | State::Cancelling => Some("a build is already running"),
            State::Discovering => Some("still discovering tasks — try again in a moment"),
            State::Failed(_) => Some("no task list — press R to retry"),
            State::Booting => Some("still starting up"),
        }
    }

    fn start_run(&mut self, spec: RunSpec) {
        self.command = self
            .project
            .as_ref()
            .map(|project| crate::gradle::runner::render_command(&project.entry, &spec));
        if let Some(command) = &self.command {
            self.log
                .push_line(format!("$ {command}").into_bytes(), false);
        }
        self.run = Some(spec.clone());
        self.pending_run = Some(spec);
        self.started = Some(Instant::now());
        self.exit = None;
        self.insight = BuildInsight::default();
        self.duration = None;
        self.state = State::Running;
        self.notice = None;
        self.quit_armed_at = None;
    }

    pub fn apply(&mut self, action: Action) -> Control {
        match action {
            Action::Quit => {
                if self.is_running() {
                    let armed = self
                        .quit_armed_at
                        .map(|at| at.elapsed() < std::time::Duration::from_secs(2))
                        .unwrap_or(false);
                    if armed {
                        return Control::Quit;
                    }
                    self.quit_armed_at = Some(Instant::now());
                    self.notice = Some("press q again to quit while building".to_string());
                    return Control::Continue;
                }
                return Control::Quit;
            }
            Action::Interrupt => {
                if self.is_running() {
                    self.state = State::Cancelling;
                } else if matches!(self.state, State::Discovering) {
                    self.cancel_discovery_requested = true;
                } else {
                    return Control::Quit;
                }
            }
            Action::CancelBuild => {
                if self.is_running() {
                    self.state = State::Cancelling;
                } else if matches!(self.state, State::Discovering) {
                    self.cancel_discovery_requested = true;
                }
            }
            Action::OpenFilter => {
                self.filter_active = true;
                self.notice = None;
            }
            Action::FilterChar(c) => {
                if let Some(input) = self.args_input.as_mut() {
                    input.push(c);
                } else if self.filter_active {
                    self.filter.push(c);
                    self.selected = 0;
                }
            }
            Action::Backspace => {
                if let Some(input) = self.args_input.as_mut() {
                    input.pop();
                } else if self.filter_active {
                    self.filter.pop();
                    self.selected = 0;
                }
            }
            Action::CloseInput => {
                if self.args_input.is_some() {
                    self.args_input = None;
                } else if self.filter_active || !self.filter.is_empty() {
                    self.filter.clear();
                    self.filter_active = false;
                    self.selected = 0;
                }
            }
            Action::OpenArgs => {
                let args = if self.args_dirty {
                    &self.pending_args
                } else {
                    self.last_run
                        .as_ref()
                        .map(|run| &run.extra_args)
                        .unwrap_or(&self.pending_args)
                };
                let current = args
                    .iter()
                    .map(|arg| crate::gradle::runner::shell_quote(arg))
                    .collect::<Vec<_>>()
                    .join(" ");
                self.args_input = Some(current);
            }
            Action::ConfirmArgs => {
                if let Some(input) = self.args_input.clone() {
                    match tokenize_args(&input) {
                        Ok(args) => {
                            self.pending_args = args;
                            self.args_dirty = true;
                            self.args_input = None;
                            self.notice = None;
                        }
                        Err(error) => self.notice = Some(error.to_string()),
                    }
                }
            }
            Action::RunSelected => {
                if let Some(refusal) = self.run_refusal() {
                    self.notice = Some(refusal.to_string());
                } else if let Some(path) = self.selected_path() {
                    self.filter_active = false;
                    self.start_run(RunSpec {
                        task_path: path,
                        extra_args: self.pending_args.clone(),
                    });
                } else {
                    self.notice = Some("no task selected".to_string());
                }
            }
            Action::Rerun => {
                if let Some(refusal) = self.run_refusal() {
                    self.notice = Some(refusal.to_string());
                } else if let Some(mut spec) = self.last_run.clone() {
                    if self.args_dirty {
                        spec.extra_args = self.pending_args.clone();
                    }
                    self.start_run(spec);
                } else {
                    self.notice = Some("nothing to rerun yet".to_string());
                }
            }
            Action::ToggleInternal => {
                self.show_internal = !self.show_internal;
                self.clamp_selection();
            }
            Action::TogglePin => self.toggle_selected_pin(),
            Action::Refresh => {
                if self.is_running() {
                    self.notice =
                        Some("a build is running — cancel it before refreshing".to_string());
                } else if matches!(self.state, State::Discovering) {
                    self.notice = Some("task discovery is already running".to_string());
                } else {
                    self.refresh_requested = true;
                    self.state = State::Discovering;
                    self.notice = None;
                }
            }
            Action::ToggleFocus => {
                self.focus = match self.focus {
                    Focus::Tasks => Focus::Log,
                    Focus::Log => Focus::Tasks,
                };
            }
            Action::Up => {
                if self.focus == Focus::Log {
                    self.log.scroll_up(1);
                } else {
                    self.selected = self.selected.saturating_sub(1);
                }
            }
            Action::Down => {
                if self.focus == Focus::Log {
                    self.log.scroll_down(1);
                } else {
                    let max = self.filtered().len().saturating_sub(1);
                    self.selected = (self.selected + 1).min(max);
                }
            }
            Action::PageUp => self.log.scroll_up(10),
            Action::PageDown => self.log.scroll_down(10),
            Action::Top => {
                if self.focus == Focus::Log {
                    self.log.scroll_up(usize::MAX / 2);
                } else {
                    self.selected = 0;
                }
            }
            Action::Bottom => {
                if self.focus == Focus::Log {
                    self.log.scroll_to_bottom();
                } else {
                    self.selected = self.filtered().len().saturating_sub(1);
                }
            }
            Action::ToggleFollow => {
                let follow = self.log.follow();
                self.log.set_follow(!follow);
            }
            Action::OpenHelp => self.help = true,
            Action::CloseHelp => self.help = false,
        }
        Control::Continue
    }

    pub fn take_pending_run(&mut self) -> Option<RunSpec> {
        self.pending_run.take()
    }

    pub fn handle_discovery(&mut self, result: anyhow::Result<DiscoveryOutput>) {
        match result {
            Ok(output) => {
                let previous = self
                    .filtered()
                    .get(self.selected)
                    .map(|task| task.path.clone());
                self.tasks = output.list;
                self.tasks.sorted();
                self.invalidate_filter();
                if !self.is_running() {
                    self.state = State::Browsing;
                }
                self.prune_usage();
                self.restore_selection(previous.as_deref());
                self.notice = output.warning;
            }
            Err(error) => {
                let text = format!("{error:#}");
                let lines: Vec<&str> = text.lines().collect();
                let start = lines.len().saturating_sub(20);
                if self.is_running() {
                    self.notice =
                        Some("task discovery failed — the running build is unaffected".to_string());
                    return;
                }
                if !self.tasks.tasks.is_empty() {
                    let summary = text.lines().next().unwrap_or("see the task dump error");
                    self.notice = Some(format!(
                        "task discovery failed — {summary} (press R to retry)"
                    ));
                    self.state = State::Browsing;
                    return;
                }
                let failure = Failure {
                    title: "task discovery failed".to_string(),
                    body: lines[start..].join("\n"),
                    hint: "press R to retry".to_string(),
                };
                self.state = State::Failed(failure);
            }
        }
    }

    pub fn handle_runner_msg(&mut self, msg: RunnerMsg) {
        match msg {
            RunnerMsg::Spawned { command } => {
                let path = self.run.as_ref().map(|run| run.task_path.clone());
                if let Some(path) = path {
                    self.record_task_run(&path, crate::usage::unix_now());
                }
                self.command = Some(command);
                self.notice = None;
            }
            RunnerMsg::Log(line) => {
                self.insight.observe(&line.bytes);
                self.log.push_line(line.bytes, line.replace);
            }
            RunnerMsg::Finished(exit) => {
                self.duration = self.started.map(|started| started.elapsed());
                self.exit = Some(exit);
                self.state = State::Browsing;
                let finished_run = self.run.take();
                if let Some(run) = &finished_run
                    && self.pending_args == run.extra_args
                {
                    self.args_dirty = false;
                }
                self.last_run = finished_run;
                self.pending_run = None;
                self.quit_armed_at = None;
                self.notice = None;
            }
            RunnerMsg::FailedToStart(error) => {
                self.notice = Some(error);
                self.state = State::Browsing;
                self.run = None;
                self.pending_run = None;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Continue,
    Quit,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gradle::project::EntryPoint;
    use crate::model::{LogLine, LogStream};
    use crate::usage::{Usage, UsageStore};
    use tempfile::TempDir;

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
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.handle_runner_msg(RunnerMsg::Spawned {
            command: "./gradlew :app:test".into(),
        });
        let entry = app.usage.entry(":app:test").expect("recorded");
        assert_eq!(entry.run_count, 1);
        assert!(entry.last_run > 0);
        let saved = UsageStore::new(cache_dir).load(&root);
        assert_eq!(saved.entry(":app:test").unwrap().run_count, 1);
    }

    #[test]
    fn failed_start_does_not_record_usage() {
        let mut app = app();
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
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
        assert!(
            UsageStore::new(cache_dir.clone())
                .load(&root)
                .is_pinned(":app:test")
        );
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
        let saved = UsageStore::new(cache_dir).load(&root);
        assert!(saved.entry(":app:test").is_some());
        assert!(saved.entry(":gone").is_none());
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

    #[test]
    fn project_change_reset_clears_tasks_selection_and_filter_cache() {
        let mut app = app();
        app.selected = 1;
        app.filter = "test".into();
        app.invalidate_filter();
        app.reset_for_project_change();
        assert!(app.tasks.tasks.is_empty());
        assert_eq!(app.selected, 0);
        assert!(app.display_rows().is_empty());
    }

    #[test]
    fn discovery_success_enters_browsing() {
        let app = app();
        assert!(matches!(app.state, State::Browsing));
        assert_eq!(app.filtered().len(), 2);
    }

    #[test]
    fn discovery_failure_with_existing_tasks_keeps_browsing() {
        let mut app = app();
        app.state = State::Discovering;
        app.handle_discovery(Err(anyhow::anyhow!("gradle exploded")));
        assert!(matches!(app.state, State::Browsing));
        assert_eq!(app.filtered().len(), 2);
        assert!(
            app.notice
                .as_deref()
                .unwrap_or("")
                .contains("task discovery failed"),
            "notice: {:?}",
            app.notice
        );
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
        for c in "test".chars() {
            app.apply(Action::FilterChar(c));
        }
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
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.apply(Action::RunSelected);
        assert!(
            app.notice
                .as_deref()
                .unwrap_or("")
                .contains("already running")
        );
    }

    #[test]
    fn enter_while_discovering_is_refused() {
        let mut app = app();
        app.state = State::Discovering;
        app.apply(Action::RunSelected);
        assert!(matches!(app.state, State::Discovering));
        assert!(app.run.is_none());
        assert!(
            app.notice.as_deref().unwrap_or("").contains("discovering"),
            "notice: {:?}",
            app.notice
        );
    }

    #[test]
    fn rerun_while_discovering_is_refused() {
        let mut app = app();
        app.state = State::Discovering;
        app.last_run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.apply(Action::Rerun);
        assert!(matches!(app.state, State::Discovering));
        assert!(app.run.is_none());
        assert!(
            app.notice.as_deref().unwrap_or("").contains("discovering"),
            "notice: {:?}",
            app.notice
        );
    }

    #[test]
    fn discovery_failure_during_a_run_keeps_running() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.handle_discovery(Err(anyhow::anyhow!("gradle exploded")));
        assert!(matches!(app.state, State::Running));
        assert!(
            app.notice
                .as_deref()
                .unwrap_or("")
                .contains("discovery failed"),
            "notice: {:?}",
            app.notice
        );
    }

    #[test]
    fn refresh_while_discovering_is_refused() {
        let mut app = app();
        app.state = State::Discovering;
        app.apply(Action::Refresh);
        assert!(!app.refresh_requested);
        assert!(
            app.notice
                .as_deref()
                .unwrap_or("")
                .contains("already running")
        );
    }

    #[test]
    fn replacing_tasks_with_the_same_length_invalidates_the_filter() {
        let mut app = app();
        assert_eq!(app.filtered()[0].name, "assemble");
        let replacement = r#"{"schema":1,"root":"/p","tasks":[
          {"projectPath":":","name":"clean","path":":clean","group":"build","description":"C","internal":false},
          {"projectPath":":app","name":"test","path":":app:test","group":"verification","description":"T","internal":false}]}"#;
        app.handle_discovery(Ok(DiscoveryOutput {
            list: TaskList::from_json(replacement.as_bytes()).unwrap(),
            warning: None,
        }));
        assert_eq!(app.filtered()[0].name, "clean");
    }

    #[test]
    fn interrupt_while_running_cancels_instead_of_quitting() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        let control = app.apply(Action::Interrupt);
        assert!(matches!(control, Control::Continue));
        assert!(matches!(app.state, State::Cancelling));
    }

    #[test]
    fn quit_asks_for_confirmation_while_running() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        let control = app.apply(Action::Quit);
        assert!(matches!(control, Control::Continue));
        assert!(
            app.notice
                .as_deref()
                .unwrap_or("")
                .contains("press q again")
        );
        let again = app.apply(Action::Quit);
        assert!(matches!(again, Control::Quit));
    }

    #[test]
    fn finished_run_keeps_args_edited_while_it_was_running() {
        let mut app = app();
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec!["--info".into()],
        });
        app.pending_args = Vec::new();
        app.args_dirty = true;
        app.handle_runner_msg(RunnerMsg::Finished(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        }));
        assert!(app.args_dirty);
        app.apply(Action::Rerun);
        assert_eq!(app.run.as_ref().unwrap().extra_args, Vec::<String>::new());
    }

    #[test]
    fn finished_run_clears_unchanged_args_as_dirty() {
        let mut app = app();
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec!["--info".into()],
        });
        app.pending_args = vec!["--info".into()];
        app.args_dirty = true;
        app.handle_runner_msg(RunnerMsg::Finished(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        }));
        assert!(!app.args_dirty);
    }

    #[test]
    fn finished_run_clears_stale_notices() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.notice = Some("press q again to quit while building".to_string());
        app.handle_runner_msg(RunnerMsg::Finished(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        }));
        assert!(app.notice.is_none(), "notice: {:?}", app.notice);
    }

    #[test]
    fn escape_without_a_filter_keeps_the_selection() {
        let mut app = app();
        app.selected = 1;
        app.apply(Action::CloseInput);
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn cancel_build_while_discovering_requests_cancellation() {
        let mut app = app();
        app.state = State::Discovering;
        let control = app.apply(Action::CancelBuild);
        assert!(matches!(control, Control::Continue));
        assert!(app.cancel_discovery_requested);
        assert!(matches!(app.state, State::Discovering));
    }

    #[test]
    fn interrupt_while_discovering_requests_cancellation() {
        let mut app = app();
        app.state = State::Discovering;
        let control = app.apply(Action::Interrupt);
        assert!(matches!(control, Control::Continue));
        assert!(app.cancel_discovery_requested);
        assert!(matches!(app.state, State::Discovering));
    }

    #[test]
    fn starting_a_run_writes_a_command_separator_to_the_log() {
        use crate::gradle::project::{EntryPoint, Project};

        let mut app = app();
        app.project = Some(Project {
            root: std::path::PathBuf::from("/p"),
            entry: EntryPoint::Wrapper(std::path::PathBuf::from("/p/gradlew")),
        });
        app.selected = 1;
        app.apply(Action::RunSelected);
        assert_eq!(app.log.len(), 1);
        let line = String::from_utf8_lossy(app.log.visible(1)[0]);
        assert!(line.contains("$ ./gradlew :app:test"), "line: {line}");
    }

    #[test]
    fn args_prompt_respects_an_explicitly_empty_args_edit() {
        let mut app = app();
        app.last_run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec!["--info".into()],
        });
        app.apply(Action::OpenArgs);
        app.args_input = Some(String::new());
        app.apply(Action::ConfirmArgs);
        app.apply(Action::OpenArgs);
        assert_eq!(app.args_input.as_deref(), Some(""));
    }

    #[test]
    fn rerun_with_explicitly_empty_args_uses_no_args() {
        let mut app = app();
        app.last_run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec!["--info".into()],
        });
        app.apply(Action::OpenArgs);
        app.args_input = Some(String::new());
        app.apply(Action::ConfirmArgs);
        app.apply(Action::Rerun);
        assert_eq!(app.run.as_ref().unwrap().extra_args, Vec::<String>::new());
    }

    #[test]
    fn finished_run_is_recorded_and_output_kept() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.handle_runner_msg(RunnerMsg::Log(LogLine {
            stream: LogStream::Stdout,
            bytes: b"hi".to_vec(),
            replace: false,
        }));
        app.handle_runner_msg(RunnerMsg::Finished(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        }));
        assert!(matches!(app.state, State::Browsing));
        assert_eq!(app.log.len(), 1);
        assert_eq!(app.last_run.as_ref().unwrap().task_path, ":app:test");
    }

    #[test]
    fn running_from_filter_returns_to_normal_mode() {
        let mut app = app();
        app.apply(Action::OpenFilter);
        app.apply(Action::FilterChar('t'));
        app.apply(Action::RunSelected);
        assert_eq!(app.mode(), InputMode::Normal);
        assert_eq!(app.run.as_ref().unwrap().task_path, ":app:test");
    }

    #[test]
    fn refresh_while_running_is_refused() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.apply(Action::Refresh);
        assert!(matches!(app.state, State::Running));
        assert!(!app.refresh_requested);
        assert!(
            app.notice
                .as_deref()
                .unwrap_or("")
                .contains("build is running")
        );
    }

    #[test]
    fn discovery_result_during_a_run_keeps_running() {
        let mut app = app();
        app.state = State::Running;
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
        app.handle_discovery(Ok(DiscoveryOutput {
            list: TaskList::from_json(TASKS.as_bytes()).unwrap(),
            warning: None,
        }));
        assert!(matches!(app.state, State::Running));
    }

    #[test]
    fn refresh_preserves_the_selected_task() {
        let mut app = app();
        app.selected = 1;
        let selected_path = app.filtered()[1].path.clone();
        app.handle_discovery(Ok(DiscoveryOutput {
            list: TaskList::from_json(TASKS.as_bytes()).unwrap(),
            warning: None,
        }));
        let selected = &app.filtered()[app.selected];
        assert_eq!(selected.path, selected_path);
    }

    #[test]
    fn resize_clamps_the_selection() {
        let mut app = app();
        app.selected = 99;
        app.on_resize(80, 24);
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn zero_sized_resize_is_ignored() {
        let mut app = app();
        app.selected = 99;
        app.on_resize(0, 0);
        assert_eq!(app.selected, 99);
    }

    #[test]
    fn ctrl_c_seam_cancels_the_spawned_runner() {
        use crate::gradle::project::{EntryPoint, Project};
        use crate::gradle::runner::{CancelPolicy, Runner};
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let shim = dir.path().join("gradle");
        fs::write(&shim, "#!/bin/sh\ntrap 'exit 130' INT\nsleep 10\n").unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        let project = Project {
            root: dir.path().to_path_buf(),
            entry: EntryPoint::OnPath(shim),
        };

        let mut app = app();
        app.project = Some(project.clone());
        app.tasks = TaskList::from_json(
            br#"{"schema":1,"root":"/p","tasks":[
              {"projectPath":":","name":"test","path":":test","group":"verification","description":"T","internal":false}]}"#,
        )
        .unwrap();
        app.tasks.sorted();
        app.selected = 0;

        app.apply(Action::RunSelected);
        let spec = app.take_pending_run().unwrap();
        let (runner, rx) = Runner::spawn(&project, &spec, CancelPolicy::fast()).unwrap();
        app.apply(Action::Interrupt);
        assert!(matches!(app.state, State::Cancelling));

        runner.cancel();
        for msg in rx {
            app.handle_runner_msg(msg);
        }
        assert!(matches!(app.state, State::Browsing));
        assert!(app.exit.unwrap().cancelled);
    }

    #[test]
    fn rerun_uses_current_args_when_set() {
        let mut app = app();
        app.last_run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec!["--info".into()],
        });
        app.pending_args = vec!["--offline".into()];
        app.args_dirty = true;
        app.apply(Action::Rerun);
        assert_eq!(app.run.as_ref().unwrap().extra_args, vec!["--offline"]);
    }

    #[test]
    fn args_prompt_round_trips_quoted_values() {
        let mut app = app();
        app.last_run = Some(RunSpec {
            task_path: ":assemble".into(),
            extra_args: vec!["-Pmsg=hello world".into()],
        });
        app.apply(Action::OpenArgs);
        assert_eq!(app.args_input.as_deref(), Some("'-Pmsg=hello world'"));
        app.apply(Action::ConfirmArgs);
        assert_eq!(app.pending_args, vec!["-Pmsg=hello world"]);
    }

    #[test]
    fn rerun_uses_last_task_and_args() {
        let mut app = app();
        app.last_run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec!["--info".into()],
        });
        app.apply(Action::Rerun);
        assert_eq!(app.run.as_ref().unwrap().task_path, ":app:test");
        assert_eq!(app.run.as_ref().unwrap().extra_args, vec!["--info"]);
        assert_eq!(app.pending_run.as_ref().unwrap().task_path, ":app:test");
    }

    #[test]
    fn args_prompt_starts_from_last_args_and_splits_on_confirm() {
        let mut app = app();
        app.last_run = Some(RunSpec {
            task_path: ":assemble".into(),
            extra_args: vec!["--info".into()],
        });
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
        for (path, ts) in [
            (":a", 10),
            (":g", 70),
            (":b", 60),
            (":d", 50),
            (":e", 40),
            (":f", 30),
        ] {
            app.usage.record(path, ts);
        }
        app.invalidate_filter();
        let rows = app.display_rows();
        let labels: Vec<&str> = rows.iter().map(|(label, _)| label.as_str()).collect();
        let paths: Vec<&str> = rows.iter().map(|(_, task)| task.path.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Pinned", "Recent", "Recent", "Recent", "Recent", "Recent", "build"
            ]
        );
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
        assert!(
            app.display_rows()
                .iter()
                .all(|(_, task)| task.path != ":app:help")
        );
        app.apply(Action::ToggleInternal);
        let rows = app.display_rows();
        assert_eq!(rows[0].0, "Pinned");
        assert_eq!(rows[0].1.path, ":app:help");
        assert_eq!(
            rows.iter()
                .filter(|(_, task)| task.path == ":app:help")
                .count(),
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
        app.started = Some(std::time::Instant::now() - Duration::from_millis(50));
        app.run = Some(RunSpec {
            task_path: ":app:test".into(),
            extra_args: vec![],
        });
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
        let duration = app.duration.expect("duration recorded");
        assert!(
            duration >= Duration::from_millis(40),
            "duration was {duration:?}"
        );
        assert_eq!(app.insight.failed_task.as_deref(), Some(":app:test"));
        assert!(matches!(app.state, State::Browsing));
    }
}
