//! Shared table layout, navigation and bounded inline previews. Only the
//! worksheet reads the backing cache or performs exports.
mod inline;
mod page;
mod render;
#[cfg(test)]
mod tests;

use crossterm::event::KeyCode;
pub(in crate::ui) use inline::InlineGrid;
pub(in crate::ui) use page::Page;
pub(in crate::ui) use render::{Grid, render};

pub(in crate::ui) const ROWS: usize = freehands_code_mode::PAGE_ROWS;

#[derive(Clone, Copy)]
pub(in crate::ui) enum Action {
    Move(KeyCode),
    Sort(usize),
    Export,
    ToggleRows,
}
