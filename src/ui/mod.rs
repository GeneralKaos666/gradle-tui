pub mod log;
pub mod status;
pub mod tasks;

#[cfg(test)]
pub mod test_util;

use ratatui::layout::{Constraint, Layout};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use crate::app::App;

pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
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
    let output = Paragraph::new("no output yet").block(Block::bordered().title(" Output "));
    frame.render_widget(output, chunks[1]);
    if !compact {
        status::draw(frame, chunks[2], app);
    }
}
