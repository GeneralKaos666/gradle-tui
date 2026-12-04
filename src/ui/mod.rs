pub mod ansi;
pub mod help;
pub mod log;
pub mod status;
pub mod tasks;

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
        let lines = vec![
            ratatui::text::Line::from(ratatui::text::Span::styled(
                failure.title.clone(),
                ratatui::style::Style::default()
                    .fg(ratatui::style::Color::Red)
                    .add_modifier(ratatui::style::Modifier::BOLD),
            )),
            ratatui::text::Line::from(""),
            ratatui::text::Line::from(failure.body.clone()),
            ratatui::text::Line::from(""),
            ratatui::text::Line::from(ratatui::text::Span::styled(
                failure.hint.clone(),
                ratatui::style::Style::default().fg(ratatui::style::Color::Yellow),
            )),
        ];
        let paragraph = ratatui::widgets::Paragraph::new(lines)
            .block(ratatui::widgets::Block::bordered().title(" Error "))
            .wrap(ratatui::widgets::Wrap { trim: false });
        frame.render_widget(paragraph, area);
        return;
    }
    let compact = area.height < 12;
    let chunks = if compact {
        Layout::vertical([Constraint::Percentage(50), Constraint::Min(3)]).split(area)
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
    if !compact {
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
    fn help_overlay_lists_keybinds() {
        let mut app = App::new();
        app.help = true;
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("cancel"), "got:\n{text}");
        assert!(text.contains("rerun"), "got:\n{text}");
        assert!(text.contains("refresh"), "got:\n{text}");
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
}
