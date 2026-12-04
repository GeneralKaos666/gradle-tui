use std::time::Instant;

use crate::gradle::project::Project;
use crate::gradle::runner::RunSpec;
use crate::model::{ExitInfo, TaskList};
use crate::ui::log::LogBuffer;

pub const LOG_CAPACITY: usize = 10_000;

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
    pub failure: Option<Failure>,
    pub spinner: usize,
    pub notice: Option<String>,
    pub quit_armed_at: Option<Instant>,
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
            failure: None,
            spinner: 0,
            notice: None,
            quit_armed_at: None,
        }
    }
}
