//! Preview limits, wrapped row offsets and hit testing share one visible file slice.
use super::super::wrap;
use super::{Action, Diff, File, PREVIEW_FILES};
use ratatui::prelude::*;
impl Diff {
    pub(in crate::ui::chat::feed::fold) fn action(
        &self,
        row: usize,
        x: u16,
        width: u16,
    ) -> Option<&Action> {
        let file = &self.files[self.file_at(row)?];
        if row == file.row
            && file
                .button(Rect::new(6, 0, width.saturating_sub(8), 1))?
                .contains(Position::new(x, 0))
        {
            file.action.as_ref()
        } else {
            None
        }
    }
    pub(super) fn grouped(&self) -> bool {
        self.git || (!self.inline && self.files.len() > PREVIEW_FILES)
    }
    pub(super) fn hidden_count(&self) -> usize {
        // A notice isn't a file. Don't let it displace a filename from the preview.
        let count = self.file_count();
        (if count == 0 { self.notices } else { count }).saturating_sub(PREVIEW_FILES)
    }
    pub(super) fn has_preview(&self) -> bool {
        self.hidden_count() > 0
    }
    pub(super) fn visible_len(&self) -> usize {
        if self.list_open || !self.has_preview() {
            return self.files.len();
        }
        if self.notices == 0 || self.file_count() == 0 {
            return PREVIEW_FILES;
        }
        self.files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.notice.is_none())
            .nth(PREVIEW_FILES)
            .map_or(self.files.len(), |(i, _)| i)
    }
    pub(super) fn visible(&self) -> &[File] {
        &self.files[..self.visible_len()]
    }
    // Inline headers contain only file totals. Notices have no counts.
    pub(super) fn header_row(&self) -> Option<usize> {
        if self.inline {
            (self.file_count() > 0).then_some(1)
        } else {
            Some(0)
        }
    }
    pub(super) fn file_count(&self) -> usize {
        self.files.len() - self.notices
    }
    pub(in crate::ui::chat::feed::fold) fn layout(&mut self, width: u16) -> usize {
        let preview = self.inline && self.file_count() == 1;
        let mut row = 1 + usize::from(self.header_row().is_some()); // gap or padding + header
        let visible = self.visible_len();
        self.other_row = None;
        for file in &mut self.files[..visible] {
            if file.other && self.other_row.is_none() {
                self.other_row = Some(row);
                row += 1;
            }
            file.row = row;
            file.starts.clear();
            if file.notice.is_some() && !file.open {
                row += 1;
                continue;
            }
            file.more = false;
            if file.open {
                let mut starts = std::mem::take(&mut file.starts);
                wrap(
                    file.body(),
                    width.saturating_sub(10),
                    &mut starts,
                    usize::MAX,
                );
                file.starts = starts;
            } else if preview {
                let text = file.patch[file.body.clone()].trim_end_matches('\n');
                // Keep the first three edits, not the hunk header or context.
                // Clip long lines in place; the expanded patch wraps in full.
                let mut offset = 0;
                for line in text.split_inclusive('\n') {
                    if line.starts_with(['+', '-']) {
                        if file.starts.len() == 3 {
                            file.more = true;
                            break;
                        }
                        file.starts.push(offset);
                        file.more |= line.trim_end_matches('\n').len()
                            > usize::from(width.saturating_sub(10))
                            || line.contains('\t');
                    } else {
                        file.more = true;
                    }
                    offset += line.len();
                }
            }
            row += file.height();
        }
        row + if self.inline { 1 } else { 2 }
    }
    pub(super) fn file_at(&self, row: usize) -> Option<usize> {
        if self.other_row == Some(row) {
            return None;
        }
        self.visible()
            .partition_point(|f| f.row <= row)
            .checked_sub(1)
    }
    pub(super) fn collapse_button(&self, inner: Rect) -> Option<(Rect, String)> {
        let label = if self.has_preview() {
            if self.list_open {
                if inner.width > 18 {
                    "▴ Show fewer files".into()
                } else {
                    "▴ Less".into()
                }
            } else {
                let n = self.hidden_count();
                let full = format!("▸ Show {n} more");
                if Span::raw(full.as_str()).width() < usize::from(inner.width) {
                    full
                } else {
                    format!("+{n}")
                }
            }
        } else if !self.inline && self.file_count() > 1 && self.files.iter().any(|f| f.open) {
            "▴ Collapse all".into()
        } else {
            return None;
        };
        let width = Span::raw(label.as_str()).width() as u16;
        (inner.width > width).then(|| (Rect::new(inner.x + 1, inner.y, width, 1), label))
    }
    pub(in crate::ui::chat::feed::fold) fn toggle(
        &mut self,
        row: usize,
        x: u16,
        width: u16,
    ) -> Option<usize> {
        if self.grouped() && self.has_preview() && Some(row) == self.header_row() {
            self.list_open = !self.list_open;
            return Some(0);
        }
        let last = self.visible().last()?;
        if row == last.row + last.height() {
            let inner = Rect::new(6, 0, width.saturating_sub(8), 1);
            if self.collapse_button(inner)?.0.contains(Position::new(x, 0)) {
                if self.has_preview() {
                    self.list_open = !self.list_open;
                } else {
                    for file in &mut self.files {
                        file.open = false;
                    }
                }
                return Some(0);
            }
            return None;
        }
        let i = self.file_at(row)?;
        let file = &mut self.files[i];
        if file.notice.is_some() && file.private.is_none() {
            return None;
        }
        if row != file.row && !((file.open || file.more) && row == file.row + file.height() - 1) {
            return None;
        }
        file.open = !file.open;
        if file.open {
            file.expand_private();
        }
        Some(file.row)
    }
}
