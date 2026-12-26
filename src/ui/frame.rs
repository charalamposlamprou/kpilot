//! The frame every main view sits in: a rounded border in the accent (the
//! main panel is always the focused one), the title on the left and, when
//! there is one, a status on the right.

use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType};

use super::theme;

/// The main panel's block: `title` top left, `status` top right.
pub fn main_block<'a>(title: Line<'a>, status: Option<Line<'a>>) -> Block<'a> {
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(theme::focus()).title(title);
    match status {
        Some(status) => block.title_top(status.right_aligned()),
        None => block,
    }
}
