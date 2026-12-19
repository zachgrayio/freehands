//! File disclosures share one plain patch. Only expanded files need wrap offsets.
mod draw;

use super::wrap;
use freehands::session::undo::{Checkpoints, Rejection, Restore};
use ratatui::prelude::*;
use std::{ops::Range, sync::Arc};

// Notices occupy a row too, but must not inflate the local file count.
const GROUP_ROWS: usize = 8;
const INLINE_ROWS: usize = 3;

pub(super) struct Diff {
    pub(super) inline: bool,
    peer: bool,
    git: bool,
    pending: Option<Box<(freehands::session::undo::GitUpdate, std::path::PathBuf)>>,
    turn: Option<String>,
    files: Vec<File>,
    total: Counts,
    notices: usize,
    rejected: usize,
    // Independent of each file disclosure so hiding the list preserves review state.
    list_open: bool,
}

#[derive(Default)]
struct File {
    patch: Arc<String>,
    name: Range<usize>,
    body: Range<usize>,
    counts: Option<Counts>,
    notice: Option<Notice>,
    row: usize,
    open: bool,
    more: bool,
    starts: Vec<usize>,
    action: Option<Action>,
}

pub(in crate::ui::feed) enum Action {
    Undo(Restore),
    Rejected,
}

#[derive(Default, Clone, Copy)]
struct Counts {
    plus: usize,
    minus: usize,
}

// Workspace headers end in counts. Split from the right for paths with spaces.
fn header(line: &str) -> Option<(&str, Counts)> {
    if !["M ", "A ", "D ", "T "].iter().any(|s| line.starts_with(s)) {
        return None;
    }
    let (rest, minus) = line.rsplit_once(" -")?;
    let (name, plus) = rest.rsplit_once(" +")?;
    Some((
        name,
        Counts {
            plus: plus.parse().ok()?,
            minus: minus.parse().ok()?,
        },
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Peer,
    Caution,
}

impl Notice {
    fn parse(line: &str) -> Option<Self> {
        if let Some((id, _)) = line
            .strip_prefix("Peer ")
            .and_then(|s| s.split_once(" edited "))
            && id.len() == 8
            && id.bytes().all(|c| c.is_ascii_hexdigit())
        {
            Some(Self::Peer)
        } else if ["Shared: ", "Unknown: ", "External: ", "Ignored: "]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        {
            Some(Self::Caution)
        } else {
            None
        }
    }
}

impl Diff {
    pub(super) fn new(patch: Arc<String>, inline: bool, open: bool) -> Self {
        let mut files = Vec::<File>::new();
        let mut pos = 0;
        for line in patch.split_inclusive('\n') {
            let trimmed = line.trim_end();
            let notice = Notice::parse(trimmed);
            // Saved patches from earlier builds included this redundant suffix.
            let title = if notice == Some(Notice::Caution) {
                trimmed.strip_suffix(" · not undoable").unwrap_or(trimmed)
            } else {
                trimmed
            };
            let parsed = header(trimmed)
                .map(|(name, counts)| (name, Some(counts)))
                .or_else(|| notice.map(|_| (title, None)));
            if let Some((name, counts)) = parsed {
                if let Some(prev) = files.last_mut() {
                    prev.body.end = pos;
                }
                files.push(File {
                    patch: patch.clone(),
                    name: pos..pos + name.len(),
                    body: pos + line.len()..patch.len(),
                    counts,
                    notice,
                    ..Default::default()
                });
            } else if files.is_empty() {
                // /diff git and unrecognized patches: preserve every byte as a single disclosure.
                files.push(File {
                    patch: patch.clone(),
                    body: 0..patch.len(),
                    ..Default::default()
                });
                break;
            }
            pos += line.len();
        }
        // Even /diff should first reveal a list, not every body in a large patch.
        if open && files.len() < GROUP_ROWS {
            for file in &mut files {
                file.open = file.notice.is_none();
            }
        }
        Self {
            // Turn reports start with every filename visible. Explicit /diff
            // requests (open bodies) retain the existing large-patch guard.
            list_open: !inline && !open,
            git: false,
            pending: None,
            peer: !files.is_empty() && files.iter().all(|f| f.notice == Some(Notice::Peer)),
            notices: files.iter().filter(|f| f.notice.is_some()).count(),
            total: Counts::sum(&files),
            files,
            inline,
            turn: None,
            rejected: 0,
        }
    }
    pub(super) fn peer(patch: Arc<String>) -> Self {
        Self {
            peer: true,
            list_open: false,
            ..Self::new(patch, false, false)
        }
    }
    pub(super) fn git(update: freehands::session::undo::GitUpdate, dir: &std::path::Path) -> Self {
        Self {
            git: true,
            pending: Some(Box::new((update, dir.to_owned()))),
            ..Self::peer(String::from("Loading Git changes…").into())
        }
    }
    pub(super) fn pending_git(
        &mut self,
    ) -> Option<(freehands::session::undo::GitUpdate, std::path::PathBuf)> {
        if !self.list_open {
            return None;
        }
        self.pending.take().map(|request| *request)
    }
    pub(super) fn loaded(&mut self, patch: anyhow::Result<Arc<String>>) {
        let patch = patch
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| String::from("Saved Git changes unavailable").into());
        *self = Self {
            git: true,
            list_open: self.list_open,
            ..Self::peer(super::super::plain_patch(patch))
        };
    }
    pub(super) fn checkpoints(&mut self, mut saved: Checkpoints) {
        if self.peer {
            return;
        }
        self.turn = saved.values().next().map(|r| r.turn().to_owned());
        for file in &mut self.files {
            if file.notice.is_some() {
                continue;
            }
            let name = file.name();
            file.action = saved
                .remove(name)
                .filter(|r| name.get(2..) == Some(&r.path))
                .map(Action::Undo);
        }
    }
    // Replacing an expanded patch can change its wrapped height. A status
    // change alone does not require remeasuring the conversation.
    pub(super) fn reject(&mut self, event: &mut Rejection) -> bool {
        if self.turn.as_deref() != Some(event.turn()) {
            return false;
        }
        if !self.inline
            && let Some(diff) = event.remaining.take()
        {
            let mut update = Self::new(super::super::plain_patch(diff.text), false, false);
            update.checkpoints(diff.actions);
            let Some(mut next) = update.files.pop() else {
                return false;
            };
            if let Some(file) = self
                .files
                .iter_mut()
                .find(|f| f.name().get(2..) == next.name().get(2..))
            {
                next.open = file.open;
                *file = next;
            } else {
                // This file originally had no net change at the end of the turn.
                self.files.push(next);
            }
            self.total = Counts::sum(&self.files);
            return true;
        }
        for file in &mut self.files {
            if let Some(Action::Undo(restore)) = &file.action
                && event.covers(restore)
            {
                file.action = Some(Action::Rejected);
                self.rejected += 1;
            }
        }
        if !self.inline {
            self.total = Counts::sum(&self.files);
        }
        false
    }
    pub(super) fn action(&self, row: usize, x: u16, width: u16) -> Option<&Action> {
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
    pub(super) fn update(&mut self, patch: Arc<String>) {
        let mut next = Self::new(patch, true, false);
        let open: std::collections::HashSet<_> = self
            .files
            .iter()
            .filter(|f| f.open)
            .map(File::name)
            .collect();
        for file in &mut next.files {
            file.open = file.notice.is_none() && open.contains(file.name());
        }
        // Keep the preview choice independent of individual file disclosures.
        next.list_open = self.list_open;
        *self = next;
    }
    fn grouped(&self) -> bool {
        self.git || (!self.inline && self.files.len() >= GROUP_ROWS)
    }
    fn has_preview(&self) -> bool {
        self.inline && self.files.len() > INLINE_ROWS
    }
    fn visible_len(&self) -> usize {
        if self.has_preview() && !self.list_open {
            INLINE_ROWS
        } else {
            self.files.len()
        }
    }
    fn visible(&self) -> &[File] {
        &self.files[..self.visible_len()]
    }
    fn collapsed(&self) -> bool {
        self.grouped() && !self.list_open
    }
    fn header_row(&self) -> usize {
        usize::from(self.inline)
    }
    fn file_count(&self) -> usize {
        self.files.len() - self.notices
    }
    pub(super) fn layout(&mut self, width: u16) -> usize {
        if self.collapsed() {
            return 1;
        }
        let preview = self.inline && self.file_count() == 1;
        let mut row = 2; // gap + inline totals, or top border + padding
        let visible = self.visible_len();
        for file in &mut self.files[..visible] {
            file.row = row;
            file.starts.clear();
            if file.notice.is_some() {
                row += 1;
                continue;
            }
            let text = file.patch[file.body.clone()].trim_end_matches('\n');
            file.more = false;
            if file.open {
                wrap(text, width.saturating_sub(10), &mut file.starts, usize::MAX);
            } else if preview {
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
    fn file_at(&self, row: usize) -> Option<usize> {
        if self.collapsed() {
            return None;
        }
        self.visible()
            .partition_point(|f| f.row <= row)
            .checked_sub(1)
    }
    fn collapse_button(&self, inner: Rect) -> Option<(Rect, &'static str)> {
        let label = if self.has_preview() {
            match (self.list_open, inner.width) {
                (true, 19..) => "▴ Show fewer files",
                (false, 18..) => "▸ Show more files",
                (true, 13..) => "▴ Show fewer",
                (false, 12..) => "▸ Show more",
                (true, _) => "▴ Less",
                (false, _) => "▸ More",
            }
        } else if self.grouped() {
            "▴ Hide files"
        } else if !self.inline && self.file_count() > 1 && self.files.iter().any(|f| f.open) {
            "▴ Collapse all"
        } else {
            return None;
        };
        let width = Span::raw(label).width() as u16;
        (inner.width > width).then(|| (Rect::new(inner.x + 1, inner.y, width, 1), label))
    }
    pub(super) fn toggle(&mut self, row: usize, x: u16, width: u16) -> Option<usize> {
        if self.grouped() && row == self.header_row() {
            self.list_open = !self.list_open;
            return Some(0);
        }
        if self.collapsed() {
            return None;
        }
        let last = self.visible().last()?;
        if row == last.row + last.height() {
            let inner = Rect::new(6, 0, width.saturating_sub(8), 1);
            if self.collapse_button(inner)?.0.contains(Position::new(x, 0)) {
                if self.grouped() || self.has_preview() {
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
        if file.notice.is_some() {
            return None;
        }
        if row != file.row && !((file.open || file.more) && row == file.row + file.height() - 1) {
            return None;
        }
        file.open = !file.open;
        Some(file.row)
    }
}

impl Counts {
    fn sum(files: &[File]) -> Self {
        let mut total = Self::default();
        for file in files {
            if let Some(c) = file.counts
                && !matches!(file.action, Some(Action::Rejected))
            {
                total.plus = total.plus.saturating_add(c.plus);
                total.minus = total.minus.saturating_add(c.minus);
            }
        }
        total
    }
}

impl File {
    fn name(&self) -> &str {
        &self.patch[self.name.clone()]
    }
    fn body(&self) -> &str {
        self.patch[self.body.clone()].trim_end_matches('\n')
    }
    fn height(&self) -> usize {
        1 + self.starts.len() + usize::from(self.open || self.more)
    }
    fn button(&self, row: Rect) -> Option<Rect> {
        let width = match self.action.as_ref()? {
            Action::Undo(_) => 4,
            Action::Rejected => 8,
        };
        (row.width >= 18).then(|| Rect::new(row.right() - width - 1, row.y, width, 1))
    }
}
