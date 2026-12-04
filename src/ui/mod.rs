pub mod ansi;
pub mod log;
pub mod status;
pub mod tasks;

#[cfg(test)]
pub mod test_util;

use ratatui::layout::{Constraint, Layout};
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
    log::draw(frame, chunks[1], app);
    if !compact {
        status::draw(frame, chunks[2], app);
    }
}
