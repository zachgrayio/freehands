use super::{
    Action, Page,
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
    expanded: bool,
    // None borrows the unsorted first page directly from the preview.
    rows: Option<Vec<Vec<Option<String>>>>,
    controls: std::cell::RefCell<Vec<(Rect, Action)>>,
}
impl InlineGrid {
    pub fn new(table: std::sync::Arc<TablePreview>) -> Self {
        Self {
            table,
            page: Page::default(),
            expanded: false,
            rows: None,
            controls: Default::default(),
        }
    }
    pub fn height(&self) -> usize {
        self.source().capacity(self.table.rows.len()) + 4
    }
    fn source(&self) -> Source {
        Source::Preview {
            expanded: self.expanded,
        }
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
            Action::ToggleRows => {
                self.expanded = !self.expanded;
                self.page.row = 0;
            }
            Action::Export => return false,
        }
        if !before.same_rows(self.page) || matches!(action, Action::ToggleRows) {
            self.rows = (!self.page.same_rows(Page::default())).then(|| {
                self.page
                    .rows_with_limit(&self.table, self.source().capacity(self.table.rows.len()))
            });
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
            self.source(),
        );
        self.controls.replace(g.draw(f.buffer_mut(), rect, skip));
    }
}
