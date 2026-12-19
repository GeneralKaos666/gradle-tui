pub mod ansi;
pub mod help;
pub mod log;
pub mod status;
pub mod tasks;
pub mod theme;

#[cfg(test)]
pub mod test_util;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};

use crate::app::App;

pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    if app.help {
        help::draw(frame, area);
        return;
    }
    if let crate::app::State::Failed(failure) = &app.state {
        let mut lines = vec![
            ratatui::text::Line::from(ratatui::text::Span::styled(
                failure.title.clone(),
                theme::header().fg(theme::ERROR),
            )),
            ratatui::text::Line::from(""),
        ];
        if failure.body.is_empty() {
            lines.push(ratatui::text::Line::from(""));
        } else {
            lines.extend(
                failure
                    .body
                    .lines()
                    .map(|line| ratatui::text::Line::from(line.to_string())),
            );
        }
        lines.push(ratatui::text::Line::from(""));
        lines.push(ratatui::text::Line::from(ratatui::text::Span::styled(
            failure.hint.clone(),
            ratatui::style::Style::default().fg(theme::WARNING),
        )));
        let paragraph = ratatui::widgets::Paragraph::new(lines)
            .block(ratatui::widgets::Block::bordered().title(" Error "))
            .wrap(ratatui::widgets::Wrap { trim: false });
        frame.render_widget(paragraph, area);
        return;
    }
    let show_status = area.height >= 4;
    let chunks = if !show_status {
        Layout::vertical([Constraint::Percentage(50), Constraint::Min(1)]).split(area)
    } else if area.height < 12 {
        Layout::vertical([
            Constraint::Percentage(50),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .split(area)
    } else {
        Layout::vertical([
            Constraint::Percentage(45),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(area)
    };

    tasks::draw(frame, chunks[0], app);
    log::draw(frame, chunks[1], app);
    if show_status {
        status::draw(frame, chunks[2], app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Failure;
    use crate::ui::test_util::buffer_text;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn stable_browsing_frame() {
        let mut app = App::new();
        app.state = crate::app::State::Browsing;
        app.command = Some("./gradlew assemble".to_string());
        app.tasks = crate::model::TaskList::from_json(
            br#"{"schema":1,"root":"/p","tasks":[
              {"projectPath":":","name":"assemble","path":":assemble","group":"build","description":"Builds","internal":false},
              {"projectPath":":app","name":"test","path":":app:test","group":"verification","description":"Tests","internal":false}]}"#,
        )
        .unwrap();
        app.tasks.sorted();
        let mut terminal = Terminal::new(TestBackend::new(120, 16)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let actual = buffer_text(terminal.backend().buffer())
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        let expected = "┌ Tasks ───────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│build                                                                                                                 │
│> assemble                                  Builds                                                                    │
│verification                                                                                                          │
│  :app:test                                 Tests                                                                     │
│2 of 2 tasks                                                                                                          │
└──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
┌ Output — follow on ──────────────────────────────────────────────────────────────────────────────────────────────────┐
│$ ./gradlew assemble                                                                                                  │
│press enter to run this task                                                                                          │
│                                                                                                                      │
│                                                                                                                      │
│                                                                                                                      │
│                                                                                                                      │
└──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
$ ./gradlew assemble  focus: tasks  / search  enter run  a args  c cancel  r rerun  t toggle  ? help";
        assert_eq!(actual, expected);
    }

    #[test]
    fn help_overlay_lists_keybinds() {
        let mut app = App::new();
        app.help = true;
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("cancel"), "got:\n{text}");
        assert!(text.contains("rerun"), "got:\n{text}");
        assert!(text.contains("refresh"), "got:\n{text}");
        assert!(text.contains("Ctrl-C"), "got:\n{text}");
        assert!(
            text.lines().any(|line| {
                let row = line.trim().trim_matches('│').trim_start();
                row.starts_with('p') && row.contains("pin")
            }),
            "missing p key row, got:\n{text}"
        );
    }

    #[test]
    fn failure_state_shows_title_body_and_hint() {
        let mut app = App::new();
        app.state = crate::app::State::Failed(Failure {
            title: "task discovery failed".to_string(),
            body: "gradle exploded".to_string(),
            hint: "press R to retry".to_string(),
        });
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("task discovery failed"), "got:\n{text}");
        assert!(text.contains("gradle exploded"), "got:\n{text}");
        assert!(text.contains("press R to retry"), "got:\n{text}");
    }

    #[test]
    fn failure_body_lines_stay_on_separate_rows() {
        let mut app = App::new();
        app.state = crate::app::State::Failed(Failure {
            title: "task discovery failed".to_string(),
            body: "first diagnostic\nsecond diagnostic".to_string(),
            hint: "press R to retry".to_string(),
        });
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(
            text.lines().any(
                |line| line.contains("second diagnostic") && !line.contains("first diagnostic")
            ),
            "got:\n{text}"
        );
    }

    #[test]
    fn tiny_frames_do_not_panic() {
        let app = App::new();
        for height in 1..=6 {
            let mut terminal = Terminal::new(TestBackend::new(20, height)).unwrap();
            terminal.draw(|f| draw(f, &app)).unwrap();
        }
    }

    #[test]
    fn short_terminal_still_shows_the_status_prompt() {
        let mut app = App::new();
        app.state = crate::app::State::Browsing;
        app.filter_active = true;
        app.filter = "test".to_string();
        let mut terminal = Terminal::new(TestBackend::new(80, 10)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("/test"), "got:\n{text}");
    }
}
