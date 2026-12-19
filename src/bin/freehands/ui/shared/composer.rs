//! Common input border and cursor styling for chat and the notebook.
use super::theme::Palette;
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Borders},
};
pub(in crate::ui) fn composer_border(p: Palette) -> Block<'static> {
    Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(p.edge)
}

pub(in crate::ui) fn style_composer(
    field: &mut ratatui_textarea::TextArea<'_>,
    p: Palette,
    picking: bool,
) {
    field.set_cursor_line_style(Style::default());
    field.set_style(Style::new().fg(p.text));
    field.set_selection_style(Style::new().bg(p.accent).fg(p.base));
    field.set_placeholder_style(Style::new().fg(p.muted));
    field.set_cursor_style(if picking {
        Style::default()
    } else {
        Style::new().bg(p.accent).fg(p.base)
    });
}
