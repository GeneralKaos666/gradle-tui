use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::{App, Focus, State};
use crate::ui::theme;

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = Vec::new();
    if let Some(input) = &app.args_input {
        spans.push(Span::styled(
            format!("args> {input}▏"),
            Style::default().fg(theme::ACCENT),
        ));
    } else if app.filter_active {
        spans.push(Span::styled(
            format!("/{}▏", app.filter),
            Style::default().fg(theme::ACCENT),
        ));
    } else {
        match &app.command {
            Some(command) => spans.push(Span::raw(format!("$ {command}"))),
            None => spans.push(Span::styled(
                "no command yet",
                Style::default().fg(theme::MUTED),
            )),
        }
    }

    if matches!(
        app.state,
        State::Running | State::Cancelling | State::Discovering
    ) {
        const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        let elapsed = app
            .started
            .map(|started| started.elapsed().as_secs())
            .unwrap_or(0);
        spans.push(Span::raw(format!(
            "  {} {:02}:{:02}",
            SPINNER[app.spinner % SPINNER.len()],
            elapsed / 60,
            elapsed % 60
        )));
    }

    if let Some(exit) = app.exit {
        if exit.cancelled {
            let label = if exit.killed {
                "  cancelled (killed)"
            } else {
                "  cancelled"
            };
            spans.push(Span::styled(label, Style::default().fg(theme::WARNING)));
        } else if let Some(code) = exit.code {
            let color = if code == 0 {
                theme::SUCCESS
            } else {
                theme::ERROR
            };
            spans.push(Span::styled(
                format!("  exit {code}"),
                Style::default().fg(color),
            ));
        } else if let Some(signal) = exit.signal {
            spans.push(Span::styled(
                format!("  killed by signal {signal}"),
                Style::default().fg(theme::ERROR),
            ));
        }
    }

    let focus = match app.focus {
        Focus::Tasks => "tasks",
        Focus::Log => "log",
    };
    spans.push(Span::styled(
        format!("  focus: {focus}"),
        Style::default().fg(theme::ACCENT),
    ));

    if let Some(notice) = &app.notice {
        spans.push(Span::styled(
            format!("  {notice}"),
            Style::default().fg(theme::WARNING),
        ));
    }
    spans.push(Span::styled(
        "  / search  enter run  a args  c cancel  r rerun  t toggle  ? help",
        Style::default().fg(theme::MUTED),
    ));
    frame.render_widget(Line::from(spans), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ExitInfo;
    use crate::ui::test_util::buffer_text;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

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
        a.exit = Some(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        });
        let text = render(&a, 80, 3);
        assert!(text.contains("exit 0"), "got:\n{text}");
    }

    #[test]
    fn shows_cancelled_state() {
        let mut a = app();
        a.exit = Some(ExitInfo {
            code: Some(130),
            signal: None,
            cancelled: true,
            killed: false,
        });
        let text = render(&a, 80, 3);
        assert!(text.contains("cancelled"), "got:\n{text}");
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        let text = render(&app(), 40, 10);
        assert!(!text.is_empty());
    }

    #[test]
    fn shows_the_filter_query_while_typing() {
        let mut a = app();
        a.filter_active = true;
        a.filter = "test".to_string();
        let text = render(&a, 120, 3);
        assert!(text.contains("/test"), "got:\n{text}");
        assert!(text.contains("/ search"), "got:\n{text}");
    }

    #[test]
    fn shows_the_args_prompt_while_typing() {
        let mut a = app();
        a.args_input = Some("--info".to_string());
        let text = render(&a, 120, 3);
        assert!(text.contains("args> --info"), "got:\n{text}");
    }

    #[test]
    fn focus_is_always_visible() {
        let text = render(&app(), 120, 3);
        assert!(text.contains("focus: tasks"), "got:\n{text}");
        let mut a = app();
        a.focus = Focus::Log;
        let text = render(&a, 120, 3);
        assert!(text.contains("focus: log"), "got:\n{text}");
    }
}
