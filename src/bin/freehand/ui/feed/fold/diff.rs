//! File disclosures share one plain patch. Only expanded files need wrap offsets.
use super::{Palette, preview_line, push_text, segment, wrap};
use freehand::session::undo::{Checkpoints, Rejection, Restore};
use ratatui::prelude::*;
use std::{ops::Range, sync::Arc};

const COLLAPSE_ALL: &str = "▴ Collapse all";

pub(super) struct Diff {
    pub(super) inline: bool,
    turn: Option<String>,
    files: Vec<File>,
    total: Counts,
    rejected: usize,
}

#[derive(Default)]
struct File {
    patch: Arc<String>,
    name: Range<usize>,
    body: Range<usize>,
    counts: Option<Counts>,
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

impl Diff {
    pub(super) fn new(patch: Arc<String>, inline: bool, open: bool) -> Self {
        let mut files = Vec::<File>::new();
        let mut pos = 0;
        for line in patch.split_inclusive('\n') {
            if let Some((name, counts)) = header(line.trim_end()) {
                if let Some(prev) = files.last_mut() {
                    prev.body.end = pos;
                }
                files.push(File {
                    patch: patch.clone(),
                    name: pos..pos + name.len(),
                    body: pos + line.len()..patch.len(),
                    counts: Some(counts),
                    open,
                    ..Default::default()
                });
            } else if files.is_empty() {
                // /diff git and unrecognized patches: preserve every byte as a single disclosure.
                files.push(File {
                    patch: patch.clone(),
                    body: 0..patch.len(),
                    open,
                    ..Default::default()
                });
                break;
            }
            pos += line.len();
        }
        Self {
            total: Counts::sum(&files),
            files,
            inline,
            turn: None,
            rejected: 0,
        }
    }
    pub(super) fn checkpoints(&mut self, mut saved: Checkpoints) {
        self.turn = saved.values().next().map(|r| r.turn().to_owned());
        for file in &mut self.files {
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
            file.open = open.contains(file.name());
        }
        *self = next;
    }
    pub(super) fn layout(&mut self, width: u16) -> usize {
        let preview = self.inline && self.files.len() == 1;
        let mut row = 2; // gap + inline totals, or top border + padding
        for file in &mut self.files {
            file.row = row;
            file.starts.clear();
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
        self.files.partition_point(|f| f.row <= row).checked_sub(1)
    }
    fn collapse_button(&self, inner: Rect) -> Option<Rect> {
        let width = Span::raw(COLLAPSE_ALL).width() as u16;
        (inner.width > width && self.files.len() > 1 && self.files.iter().any(|f| f.open))
            .then(|| Rect::new(inner.x + 1, inner.y, width, 1))
    }
    pub(super) fn toggle(&mut self, row: usize, x: u16, width: u16) -> Option<usize> {
        let last = self.files.last()?;
        if !self.inline && row == last.row + last.height() {
            let inner = Rect::new(6, 0, width.saturating_sub(8), 1);
            if self.collapse_button(inner)?.contains(Position::new(x, 0)) {
                for file in &mut self.files {
                    file.open = false;
                }
                return Some(0);
            }
            return None;
        }
        let i = self.file_at(row)?;
        let file = &mut self.files[i];
        if row != file.row && !((file.open || file.more) && row == file.row + file.height() - 1) {
            return None;
        }
        file.open = !file.open;
        Some(file.row)
    }
    pub(super) fn draw(&self, frame: &mut Frame, rect: Rect, cut: usize, p: Palette, title: &str) {
        let Some(last) = self.files.last() else {
            return;
        };
        let bottom = last.row + last.height();
        for (i, row) in (cut..).zip(rect.rows()) {
            frame.render_widget(" │".fg(p.edge), row);
            if row.width < 10 || self.inline && (i == 0 || i == bottom) {
                continue;
            }
            let edge = Rect::new(row.x + 4, row.y, row.width - 4, 1);
            let at = |x, w| Rect::new(edge.x + x, edge.y, w, 1);
            let w = edge.width;
            let file = self
                .file_at(i)
                .filter(|_| i < bottom)
                .map(|idx| &self.files[idx]);
            let border = if self.rejected == self.files.len()
                || file.is_some_and(|f| matches!(f.action, Some(Action::Rejected)))
            {
                p.muted
            } else {
                p.warn
            };
            if self.inline {
                frame.render_widget("┃".fg(border), edge);
            } else if i == 0 || i == bottom + 1 {
                let (a, b) = if i == 0 {
                    ("╭", "╮")
                } else {
                    ("╰", "╯")
                };
                frame.render_widget(
                    format!("{a}{}{b}", "─".repeat(w as usize - 2)).fg(border),
                    edge,
                );
            } else {
                frame.render_widget("│".fg(border), edge);
                frame.render_widget("│".fg(border), at(w - 1, 1));
            }
            let inner = at(2, w - 4);
            if i == usize::from(self.inline) {
                let n = if self.inline {
                    self.files.len()
                } else {
                    self.files.len() - self.rejected
                };
                let noun = if n == 1 { "file" } else { "files" };
                let mut stats = Line::from(format!(" {n} {noun} · ").fg(p.muted));
                self.total.append(&mut stats, p);
                if self.inline {
                    frame.render_widget(stats, inner);
                    continue;
                }
                let label = if last.counts.is_none() || matches!(title, "Changes" | "Last turn") {
                    title
                } else {
                    "Turn changes"
                };
                let line = Line::from(format!(" {label} ").fg(p.text).bold());
                if last.counts.is_some() {
                    stats.push_span(" ");
                    if stats.width() <= inner.width as usize {
                        let used = stats.width();
                        frame.render_widget(stats.right_aligned(), inner);
                        if line.width() + used > inner.width as usize {
                            continue;
                        }
                    }
                }
                frame.render_widget(line, inner);
            } else if !self.inline && i == bottom && last.counts.is_some() {
                let mut available = inner.width;
                if let Some(button) = self.collapse_button(inner) {
                    frame.render_widget(COLLAPSE_ALL.fg(p.accent).underlined(), button);
                    available = available.saturating_sub(button.width + 2);
                }
                for note in [
                    "May include edits from other processes ",
                    "May include external edits ",
                    "External edits possible ",
                ] {
                    if note.len() <= usize::from(available) {
                        frame.render_widget(Line::from(note.fg(p.muted)).right_aligned(), inner);
                        break;
                    }
                }
            } else if let Some(file) = file {
                file.draw(frame, inner, i, p);
            }
        }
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
    fn append(self, line: &mut Line<'_>, p: Palette) {
        line.push_span(format!("+{}", self.plus).fg(p.good));
        line.push_span(format!(" −{}", self.minus).fg(p.error));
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
    fn draw(&self, frame: &mut Frame, mut row: Rect, i: usize, p: Palette) {
        let offset = i - self.row;
        let mut line = Line::default();
        if offset == 0 {
            line.push_span(if self.open { " ▾ " } else { " ▸ " }.fg(p.accent));
            if let (Some(action), Some(button)) = (&self.action, self.button(row)) {
                let label = match action {
                    Action::Undo(_) => "Undo".fg(p.accent).underlined(),
                    Action::Rejected => "Rejected".fg(p.muted).bold(),
                };
                frame.render_widget(label, button);
                row.width -= button.width + 2;
            }
            let mut width = row.width;
            if let Some(counts) = self.counts
                && !matches!(self.action, Some(Action::Rejected))
            {
                let mut stats = Line::default();
                counts.append(&mut stats, p);
                stats.push_span(" ");
                if width as usize >= stats.width() + self.name.len().min(20) + 5 {
                    width -= stats.width() as u16 + 1;
                    frame.render_widget(stats.right_aligned(), row);
                }
            }
            let name = if self.name.is_empty() {
                "Patch"
            } else {
                self.name()
            };
            preview_line(&mut line, name, width, p.text);
        } else if offset > self.starts.len() {
            line.push_span("   ");
            let label = if self.open {
                "▴ Collapse"
            } else {
                "▸ Show more"
            };
            line.push_span(label.fg(p.accent).underlined());
        } else {
            let text = self.body();
            let start = self.starts[offset - 1];
            let first = text[..start].rfind('\n').map_or(0, |n| n + 1);
            let color = match text.as_bytes()[first] {
                b'+' => p.good,
                b'-' => p.error,
                b'@' => p.accent,
                _ => p.muted,
            };
            if color == p.good || color == p.error {
                frame
                    .buffer_mut()
                    .set_style(row, Style::new().bg(tint(p.base, color)));
            }
            line.push_span("  ");
            if self.open {
                push_text(&mut line, segment(text, &self.starts, offset - 1), color);
            } else {
                preview_line(
                    &mut line,
                    text[start..].lines().next().unwrap_or_default(),
                    row.width,
                    color,
                );
            }
        }
        frame.render_widget(line, row);
    }
}

fn tint(base: Color, ink: Color) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(x, y, z)) = (base, ink) else {
        return base;
    };
    let mix = |a: u8, b: u8| ((u16::from(a) * 7 + u16::from(b)) / 8) as u8;
    Color::Rgb(mix(r, x), mix(g, y), mix(b, z))
}
