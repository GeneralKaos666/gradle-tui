use crate::ui::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

const KEYS: [(&str, &str); 15] = [
    ("/", "search tasks"),
    ("Enter", "run selected task"),
    ("a", "edit extra gradle args"),
    ("c", "cancel the running build or discovery"),
    ("Ctrl-C", "cancel the running build or discovery"),
    ("r", "rerun last task"),
    ("t", "toggle internal tasks"),
    ("p", "pin or unpin selected task"),
    ("R", "refresh task discovery"),
    ("Tab", "focus list or output"),
    ("j / k", "move selection or scroll"),
    ("f", "toggle output follow"),
    ("g / G", "jump in output"),
    ("q", "quit (twice while building)"),
    ("Esc", "close filter or overlay"),
];

pub fn draw(frame: &mut Frame, area: Rect) {
    let width = area.width.min(64);
    let height = (KEYS.len() as u16 + 4).min(area.height);
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    let lines: Vec<Line> = KEYS
        .iter()
        .map(|(key, action)| {
            Line::from(vec![
                Span::styled(
                    format!("{key:<10}"),
                    Style::default()
                        .fg(theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(*action),
            ])
        })
        .collect();
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::bordered().title(" Help — press ? or Esc to close "))
            .wrap(Wrap { trim: false }),
        popup,
    );
}
