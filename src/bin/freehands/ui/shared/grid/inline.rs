use super::{
    Action, Page, ROWS,
    render::{Source, render_page},
};
use crate::ui::shared::theme::Palette;
use freehands_code_mode::TablePreview;
use ratatui::prelude::*;

/// Only the bounded wire rows live in chat. Larger, file-backed reads and
/// exports stay in Code, which owns the cancellable grid jobs.
pub(in crate::ui) struct InlineGrid {
    table: std::sync::Arc<TablePreview>,
    page: Page,
    // None borrows the unsorted first page directly from the preview.
    rows: Option<Vec<Vec<Option<String>>>>,
    controls: std::cell::RefCell<Vec<(Rect, Action)>>,
}
impl InlineGrid {
    pub fn new(table: std::sync::Arc<TablePreview>) -> Self {
        Self {
            table,
            page: Page::default(),
            rows: None,
            controls: Default::default(),
        }
    }
    pub fn height(&self) -> usize {
        self.table.rows.len().min(ROWS) + 4
    }
    pub fn click(&mut self, x: u16, y: usize) -> bool {
        let Ok(y) = u16::try_from(y) else {
            return false;
        };
        let Some(&(_, action)) = self
            .controls
            .get_mut()
            .iter()
            .find(|(r, _)| r.contains(Position::new(x, y)))
        else {
            return false;
        };
        let before = self.page;
        match action {
            Action::Sort(col) => self.page.sort(col),
            Action::Move(key) => self.page.step(key, &self.table),
            Action::Export => return false,
        }
        if !before.same_rows(self.page) {
            self.rows =
                (!self.page.same_rows(Page::default())).then(|| self.page.rows(&self.table));
        }
        true
    }
    pub fn draw(&self, f: &mut Frame, rect: Rect, skip: usize, p: Palette) {
        let g = render_page(
            &self.table,
            self.page,
            self.rows.as_deref(),
            rect.width.into(),
            p,
            Source::Preview,
        );
        self.controls.replace(g.draw(f.buffer_mut(), rect, skip));
    }
}
