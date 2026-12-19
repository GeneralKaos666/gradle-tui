use std::collections::VecDeque;
use std::fmt::Write as _;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::app::{App, State};
use crate::ui::ansi;
use crate::ui::theme;

pub struct LogBuffer {
    lines: VecDeque<Vec<u8>>,
    capacity: usize,
    max_bytes: usize,
    total_bytes: usize,
    follow: bool,
    scroll_offset: usize,
}

impl LogBuffer {
    pub fn new(capacity: usize) -> LogBuffer {
        LogBuffer::with_limits(capacity, 32 * 1024 * 1024)
    }

    pub fn with_limits(capacity: usize, max_bytes: usize) -> LogBuffer {
        LogBuffer {
            lines: VecDeque::new(),
            capacity,
            max_bytes,
            total_bytes: 0,
            follow: true,
            scroll_offset: 0,
        }
    }

    #[cfg(test)]
    pub fn push(&mut self, line: Vec<u8>) {
        self.push_line(line, false);
    }

    pub fn push_line(&mut self, line: Vec<u8>, replace: bool) {
        let mut line: Vec<u8> = line
            .into_iter()
            .filter(|byte| *byte != b'\r' && *byte != b'\n')
            .collect();
        if line.is_empty() {
            return;
        }
        line.truncate(self.max_bytes);
        if replace
            && !self.lines.is_empty()
            && let Some(removed) = self.lines.pop_back()
        {
            self.total_bytes = self.total_bytes.saturating_sub(removed.len());
        }
        self.total_bytes += line.len();
        self.lines.push_back(line);
        while self.lines.len() > self.capacity
            || (self.total_bytes > self.max_bytes && self.lines.len() > 1)
        {
            if let Some(removed) = self.lines.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
            }
        }
        if self.follow {
            self.scroll_offset = 0;
        } else if !replace {
            self.scroll_offset = (self.scroll_offset + 1).min(self.lines.len().saturating_sub(1));
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn follow(&self) -> bool {
        self.follow
    }

    pub fn set_follow(&mut self, on: bool) {
        self.follow = on;
        if on {
            self.scroll_offset = 0;
        }
    }

    pub fn scroll_up(&mut self, n: usize) {
        self.follow = false;
        let max = self.lines.len().saturating_sub(1);
        self.scroll_offset = (self.scroll_offset + n).min(max);
    }

    pub fn scroll_down(&mut self, n: usize) {
        self.scroll_offset = self.scroll_offset.saturating_sub(n);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
        self.follow = true;
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn visible(&self, height: usize) -> Vec<&[u8]> {
        if height == 0 {
            return Vec::new();
        }
        let start = self
            .lines
            .len()
            .saturating_sub(height.saturating_add(self.scroll_offset));
        self.lines
            .iter()
            .skip(start)
            .take(height)
            .map(Vec::as_slice)
            .collect()
    }
}

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let indicator = if app.log.follow() {
        "follow on".to_string()
    } else {
        format!("{} lines back", app.log.scroll_offset())
    };
    let mut title = format!("Output — {indicator}");
    if matches!(app.state, State::Running | State::Cancelling) {
        let _ = write!(title, " · {} tasks", app.insight.tasks_seen);
        if let Some(task) = &app.insight.current_task {
            let _ = write!(title, " · {task}");
        }
    } else {
        let failed = app.exit.is_some_and(|exit| {
            !exit.cancelled && (exit.code.is_some_and(|code| code != 0) || exit.signal.is_some())
        });
        if failed {
            title.push_str(" · FAILED");
            if let Some(task) = &app.insight.failed_task {
                let _ = write!(title, " {task}");
            }
            if let Some(summary) = &app.insight.failure_summary {
                let _ = write!(title, " — {summary}");
            }
        }
    }
    let block = Block::bordered().title(format!(" {title} "));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if app.log.is_empty() {
        let dim = theme::muted();
        let preview = app.command.clone().or_else(|| app.preview_command());
        let lines = match preview {
            Some(command) => vec![
                Line::from(Span::styled(
                    format!("$ {command}"),
                    Style::default().fg(theme::SUCCESS),
                )),
                Line::from(Span::styled("press enter to run this task", dim)),
            ],
            None => vec![Line::from(Span::styled("no output yet", dim))],
        };
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    let lines: Vec<Line> = app
        .log
        .visible(inner.height as usize)
        .into_iter()
        .map(|bytes| Line::from(ansi::parse(bytes)))
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_util::buffer_text;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| super::draw(f, f.area(), app)).unwrap();
        buffer_text(terminal.backend().buffer())
    }

    #[test]
    fn evicts_oldest_at_capacity() {
        let mut log = LogBuffer::new(3);
        for line in ["a", "b", "c", "d"] {
            log.push(line.as_bytes().to_vec());
        }
        assert_eq!(log.len(), 3);
        assert_eq!(
            log.visible(10),
            vec![b"b".as_slice(), b"c".as_slice(), b"d".as_slice()]
        );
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
    fn carriage_return_replaces_the_current_line() {
        let mut log = LogBuffer::new(10);
        log.push_line(b"10%".to_vec(), true);
        log.push_line(b"20%".to_vec(), true);
        log.push_line(b"30%".to_vec(), true);
        assert_eq!(log.len(), 1);
        assert_eq!(log.visible(1), vec![b"30%".as_slice()]);
    }

    #[test]
    fn empty_pushes_are_skipped() {
        let mut log = LogBuffer::new(10);
        log.push(b"\n".to_vec());
        assert!(log.is_empty());
    }

    #[test]
    fn previews_the_command_before_the_first_run() {
        let mut app = App::new();
        app.project = Some(crate::gradle::project::Project {
            root: std::path::PathBuf::from("/p"),
            entry: crate::gradle::project::EntryPoint::Wrapper(std::path::PathBuf::from(
                "/p/gradlew",
            )),
        });
        app.tasks = crate::model::TaskList::from_json(
            br#"{"schema":1,"root":"/p","tasks":[
              {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"B","internal":false}]}"#,
        )
        .unwrap();
        app.tasks.sorted();
        let text = render(&app, 80, 10);
        assert!(text.contains("$ ./gradlew :assemble"), "got:\n{text}");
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
        for i in 0..50 {
            app.log.push(format!("line{i}").into_bytes());
        }
        app.log.scroll_up(3);
        let text = render(&app, 60, 12);
        assert!(text.contains("line46"), "got:\n{text}");
        assert!(!text.contains("follow on"), "got:\n{text}");
    }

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
}
