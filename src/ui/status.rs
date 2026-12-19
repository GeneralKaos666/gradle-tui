use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Focus, State};
use crate::ui::theme;

fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

fn single_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

fn clip(text: &str, width: usize) -> String {
    let text = single_line(text);
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text;
    }
    if width == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width - 1 {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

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
            Some(command) => {
                let budget = (area.width as usize / 2).max(8);
                spans.push(Span::raw(format!("$ {}", clip(command, budget))));
            }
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
        let duration = app
            .duration
            .map(|d| format!(" in {}", format_duration(d)))
            .unwrap_or_default();
        if exit.cancelled {
            let base = if exit.killed {
                "  cancelled (killed)"
            } else {
                "  cancelled"
            };
            spans.push(Span::styled(
                format!("{base}{duration}"),
                Style::default().fg(theme::WARNING),
            ));
        } else if let Some(code) = exit.code {
            let color = if code == 0 {
                theme::SUCCESS
            } else {
                theme::ERROR
            };
            spans.push(Span::styled(
                format!("  exit {code}{duration}"),
                Style::default().fg(color),
            ));
        } else if let Some(signal) = exit.signal {
            spans.push(Span::styled(
                format!("  killed by signal {signal}{duration}"),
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
        let budget = (area.width as usize / 3).max(8);
        spans.push(Span::styled(
            format!("  {}", clip(notice, budget)),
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
        assert!(!text.contains(" in "), "unexpected duration:\n{text}");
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
    fn long_command_and_notice_do_not_hide_the_exit_and_focus() {
        let mut a = app();
        a.command = Some("x".repeat(300));
        a.notice = Some("y".repeat(300));
        a.exit = Some(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        });
        let text = render(&a, 80, 3);
        assert!(text.contains("exit 0"), "got:\n{text}");
        assert!(text.contains("focus:"), "got:\n{text}");
    }

    #[test]
    fn multiline_notices_are_flattened() {
        let mut a = app();
        a.notice = Some("first\nsecond".to_string());
        let text = render(&a, 120, 3);
        assert!(text.contains("first second"), "got:\n{text}");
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

    #[test]
    fn formats_duration_in_seconds_and_minutes() {
        assert_eq!(
            super::format_duration(std::time::Duration::from_millis(500)),
            "0s"
        );
        assert_eq!(
            super::format_duration(std::time::Duration::from_secs(0)),
            "0s"
        );
        assert_eq!(
            super::format_duration(std::time::Duration::from_secs(59)),
            "59s"
        );
        assert_eq!(
            super::format_duration(std::time::Duration::from_secs(65)),
            "1m 05s"
        );
    }

    #[test]
    fn shows_duration_with_exit_and_cancel_labels() {
        let mut a = app();
        a.exit = Some(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        });
        a.duration = Some(std::time::Duration::from_secs(4));
        let text = render(&a, 80, 3);
        assert!(text.contains("exit 0 in 4s"), "got:\n{text}");
        let mut b = app();
        b.exit = Some(ExitInfo {
            code: Some(130),
            signal: None,
            cancelled: true,
            killed: false,
        });
        b.duration = Some(std::time::Duration::from_secs(2));
        let text = render(&b, 80, 3);
        assert!(text.contains("cancelled in 2s"), "got:\n{text}");
        let mut c = app();
        c.exit = Some(ExitInfo {
            code: None,
            signal: Some(9),
            cancelled: false,
            killed: false,
        });
        c.duration = Some(std::time::Duration::from_secs(1));
        let text = render(&c, 80, 3);
        assert!(text.contains("killed by signal 9 in 1s"), "got:\n{text}");
        let mut d = app();
        d.exit = Some(ExitInfo {
            code: None,
            signal: None,
            cancelled: true,
            killed: true,
        });
        d.duration = Some(std::time::Duration::from_secs(3));
        let text = render(&d, 80, 3);
        assert!(text.contains("cancelled (killed) in 3s"), "got:\n{text}");
    }

    #[test]
    fn shows_exit_without_duration_suffix() {
        let mut a = app();
        a.exit = Some(ExitInfo {
            code: Some(0),
            signal: None,
            cancelled: false,
            killed: false,
        });
        let text = render(&a, 80, 3);
        assert!(text.contains("exit 0"), "got:\n{text}");
        assert!(!text.contains(" in "), "unexpected duration:\n{text}");
        let mut b = app();
        b.exit = Some(ExitInfo {
            code: None,
            signal: Some(9),
            cancelled: false,
            killed: false,
        });
        let text = render(&b, 80, 3);
        assert!(text.contains("killed by signal 9"), "got:\n{text}");
        assert!(!text.contains(" in "), "unexpected duration:\n{text}");
    }
}
