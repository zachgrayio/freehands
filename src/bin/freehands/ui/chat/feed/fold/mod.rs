//! One logical feed row per disclosure. Cache byte offsets, not styled rows.
mod cell;
mod diff;
mod notebook;
mod processes;
mod status;
use status::Status;
mod updates;

use super::{Feed, Kind, Row, clean};
use crate::ui::shared::theme::Palette;
use crate::ui::shared::{push_text, syntax};
use diff::Diff;
pub(super) use diff::{Action, IgnoredDiffs};
use ratatui::prelude::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct Fold {
    notebook: bool,
    title: String,
    open: bool,
    content: Content,
    hidden: bool,
}

enum Content {
    Tasks {
        rows: Vec<usize>,
        count: usize,
    },
    Diff(Diff),
    Tool {
        titled: bool,
        compact: bool,
        status: Status,
        command: Section,
        output: Option<Output>,
    },
}

#[derive(Default)]
struct Output {
    failed: bool,
    text: String,
    lines: usize,
    open: bool,
    starts: Vec<usize>,
}

#[derive(Default)]
struct Section {
    text: String,
    // Keep collapsed cells cheap, including on long journal replays.
    notebook: Option<Box<cell::Cell>>,
    starts: Vec<usize>,
    full: bool,
    omitted: usize,
}

// Compact commands put status after the source rather than above it.
fn command_row(compact: bool) -> usize {
    if compact { 0 } else { 2 }
}

impl Fold {
    pub(super) fn sync_live(&mut self) -> bool {
        if !self.notebook {
            return matches!(
                &self.content,
                Content::Tool {
                    titled: false,
                    compact,
                    status,
                    ..
                } if *compact == status.has_sample()
            );
        }
        let Content::Tool {
            command, status, ..
        } = &mut self.content
        else {
            return false;
        };
        let Some(members) = status.take_live_members() else {
            return false;
        };
        if members.is_empty() {
            return false;
        }
        let Some(cell) = &mut command.notebook else {
            return false;
        };
        match &mut cell.tree {
            Some(tree) => tree.update(members) && !cell.collapsed,
            None => {
                cell.tree = Some(Box::new(processes::Tree::new(members)));
                !cell.collapsed
            }
        }
    }
    pub(super) fn is_group(&self) -> bool {
        matches!(self.content, Content::Tasks { .. })
    }
    pub(super) fn layout(&mut self, width: u16) -> usize {
        if self.notebook {
            match &mut self.content {
                Content::Tasks { .. } => return 0,
                Content::Tool {
                    command, output, ..
                } => return cell::layout(command, output.as_mut(), width),
                Content::Diff(_) => (),
            }
        } else if self.hidden {
            return match &self.content {
                Content::Diff(diff) => diff.peer_notices().count(),
                _ => 0,
            };
        }
        match &mut self.content {
            Content::Tasks { .. } => 1,
            Content::Diff(diff) => diff.layout(width),
            Content::Tool {
                command,
                output,
                compact,
                titled,
                status,
            } => {
                // Freeze the choice until the next measurement so live watch updates
                // cannot change row offsets between layout, paint and hit testing.
                *compact = !*titled && !status.has_sample();
                let header = command_row(*compact);
                if !self.open {
                    return header
                        + 1
                        + usize::from(*compact && output.as_ref().is_some_and(|o| o.failed));
                }
                // The disclosure row is itself the first line of the command.
                command.layout(width.saturating_sub(8), 1);
                let mut height = header + command.height() + usize::from(*compact);
                if let Some(out) = output {
                    height += 1;
                    if out.open {
                        out.starts.clear();
                        wrap(
                            &out.text,
                            width.saturating_sub(10),
                            &mut out.starts,
                            usize::MAX,
                        );
                        height += out.starts.len();
                    }
                }
                height
            }
        }
    }

    pub(super) fn action(&self, row: usize, x: u16, width: u16) -> Option<(&Action, bool)> {
        if self.hidden && !self.notebook {
            return None;
        }
        let Content::Diff(diff) = &self.content else {
            return None;
        };
        Some((diff.action(row, x, width)?, diff.inline))
    }
    pub(super) fn request_git(
        &mut self,
        id: usize,
        row: usize,
        loads: &mut tokio::task::JoinSet<(usize, usize, anyhow::Result<std::sync::Arc<String>>)>,
    ) {
        // Bound concurrent snapshot reads when scrolling through a long history.
        if loads.len() < 2
            && let Content::Diff(diff) = &mut self.content
            && let Some((update, dir)) = diff.pending_git()
        {
            loads.spawn(async move { (id, row, update.patch(&dir).await) });
        }
    }
    // Return the header to keep in sight, relative to the top of the fold.
    pub(super) fn toggle(&mut self, offset: usize, x: u16, width: u16) -> Option<usize> {
        if self.hidden && !self.notebook {
            return None;
        }
        match &mut self.content {
            Content::Tasks { .. } => return None,
            Content::Diff(diff) => return diff.toggle(offset, x, width),
            Content::Tool {
                command,
                output,
                compact,
                ..
            } => {
                if self.notebook {
                    return cell::toggle(command, offset, x, width);
                }
                let header = command_row(*compact);
                if !self.open || offset <= header {
                    command.full = false;
                } else {
                    let output_at = header + command.height() + usize::from(*compact);
                    if offset == output_at {
                        let out = output.as_mut()?;
                        if out.lines == 0 {
                            return None;
                        }
                        out.open = !out.open;
                        return Some(output_at);
                    }
                    if offset + 1 != header + command.height() || command.omitted == 0 {
                        return None;
                    }
                    command.full = !command.full;
                    return Some(header);
                }
            }
        }
        self.open = !self.open;
        Some(0)
    }

    pub(super) fn draw(&self, f: &mut Frame, rect: Rect, cut: usize, p: Palette, handle: Rect) {
        if self.notebook && matches!(self.content, Content::Tool { .. }) {
            return self.draw_cell(f, rect, cut, p, handle);
        }
        if self.hidden
            && !self.notebook
            && let Content::Diff(diff) = &self.content
        {
            for (notice, row) in diff.peer_notices().skip(cut).zip(rect.rows()) {
                f.render_widget(
                    Line::from(vec![" │  ".fg(p.edge), "┃ ".fg(p.good), notice.fg(p.good)]),
                    row,
                );
            }
            return;
        }
        let (command, output, titled, status, compact) = match &self.content {
            Content::Tasks { count, .. } => {
                let arrow = if self.open { "▾" } else { "▸" };
                f.render_widget(
                    Line::from(vec![
                        " │  ".fg(p.edge),
                        format!("{arrow} Tasks ({count})").fg(p.accent).bold(),
                    ]),
                    rect,
                );
                return;
            }
            Content::Diff(diff) => return diff.draw(f, rect, cut, p, &self.title),
            Content::Tool {
                command,
                output,
                titled,
                status,
                compact,
            } => (command, output, *titled, status, *compact),
        };
        let header = command_row(compact);
        let source_rows = if self.open { command.height() } else { 1 };
        let status_row = if compact { source_rows } else { 1 };
        let output_at = header + source_rows + usize::from(compact);
        let (title, exit) = self
            .title
            .rsplit_once(" · exit ")
            .map_or((self.title.as_str(), None), |(title, exit)| {
                (title, Some(exit))
            });
        for (i, mut row) in (cut..).zip(rect.rows()) {
            let mut line = Line::from(" │  ".fg(p.edge));
            if i < header {
                status.draw(f, &mut row, &mut line, i, p);
            }
            if i == status_row {
                if compact {
                    line.push_span("    ");
                }
                if output.is_none() {
                    line.push_span("running…".fg(p.muted));
                } else if let Some(exit) = exit {
                    line.push_span("exit ".fg(p.muted));
                    preview_line(&mut line, exit, row.width, p.muted);
                } else {
                    line.push_span("exit not recorded".fg(p.muted));
                }
            } else if i < header {
                let label = if titled {
                    title
                } else if let Some(cell) = &command.notebook {
                    cell.mode.label()
                } else {
                    "Code"
                };
                preview_line(&mut line, label, row.width, p.muted);
            } else if i == header && (!self.open || !command.full) {
                let arrow = if self.open { "  ▾ " } else { "  ▸ " };
                line.push_span(arrow.fg(p.muted));
                preview_line(&mut line, &command.text, row.width, p.muted);
            } else if i < header + command.height() {
                line.push_span(if i == header { "  ▾ " } else { "    " }.fg(p.muted));
                command.draw(&mut line, i - header, p);
            } else if let Some(out) = output {
                line.push_span("    ");
                let offset = i - output_at;
                if offset == 0 {
                    if out.lines == 0 {
                        line.push_span("Output · not recorded".fg(p.muted));
                    } else {
                        let arrow = if out.open { "▾" } else { "▸" };
                        let noun = if out.lines == 1 { "line" } else { "lines" };
                        line.push_span(
                            format!("{arrow} Output ({} {noun})", out.lines).fg(p.accent),
                        );
                    }
                } else {
                    line.push_span("  ");
                    push_text(
                        &mut line,
                        segment(&out.text, &out.starts, offset - 1),
                        p.muted,
                    );
                }
            }
            f.render_widget(line, row);
        }
    }
}

impl Section {
    fn new(text: &str) -> Self {
        Self {
            text: clean(text),
            ..Self::default()
        }
    }
    fn layout(&mut self, width: u16, preview: usize) {
        self.starts.clear();
        if let Some(cell) = &self.notebook
            && cell.mode.is_notebook()
        {
            let cell = cell
                .syntax
                .get_or_init(|| syntax::Cell::notebook(&self.text, cell.mode));
            wrap(&cell.text, width, &mut self.starts, usize::MAX);
            self.full = true;
            return;
        }
        let limit = if self.full { usize::MAX } else { preview + 1 };
        wrap(&self.text, width, &mut self.starts, limit);
        // Count a partially shown logical line among the hidden lines.
        self.omitted = self
            .starts
            .get(preview)
            .map_or(0, |&n| self.text[n..].lines().count());
        if self.omitted == 0 {
            self.full = false;
        }
    }
    fn height(&self) -> usize {
        // In preview mode the first hidden row is replaced by the link.
        self.starts.len() + usize::from(self.full && self.omitted != 0)
    }
    fn draw<'a>(&'a self, line: &mut Line<'a>, i: usize, p: Palette) {
        if self.omitted > 0 && i + 1 == self.height() {
            let action = if self.full {
                "▴ Collapse".to_owned()
            } else {
                let noun = if self.omitted == 1 { "line" } else { "lines" };
                format!("▸ +{} {noun} · Show all", self.omitted)
            };
            line.push_span(action.fg(p.accent).underlined());
        } else if let Some(cell) = self.notebook.as_ref().and_then(|c| c.syntax.get()) {
            let text = segment(&cell.text, &self.starts, i);
            cell.draw(line, self.starts[i], text.len(), p);
        } else {
            push_text(line, segment(&self.text, &self.starts, i), p.muted);
        }
    }
}

fn segment<'a>(text: &'a str, starts: &[usize], i: usize) -> &'a str {
    let end = starts.get(i + 1).copied().unwrap_or(text.len());
    text[starts[i]..end].trim_end_matches('\n')
}

fn wrap(text: &str, width: u16, starts: &mut Vec<usize>, limit: usize) {
    let width = usize::from(width.max(1));
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        starts.push(offset);
        if starts.len() == limit {
            break;
        }
        let content = line.trim_end_matches('\n');
        if content.is_ascii() && !content.contains('\t') {
            let wraps = (width..content.len()).step_by(width);
            starts.extend(wraps.take(limit - starts.len()).map(|i| offset + i));
        } else {
            let mut col = 0;
            for (i, g) in content.grapheme_indices(true) {
                let len = if g == "\t" { 4 } else { g.width() };
                if col > 0 && col + len > width {
                    starts.push(offset + i);
                    if starts.len() == limit {
                        return;
                    }
                    col = 0;
                }
                col += len;
            }
        }
        offset += line.len();
        if starts.len() == limit {
            break;
        }
    }
}

fn preview_line<'a>(line: &mut Line<'a>, text: &'a str, width: u16, color: Color) {
    let width = usize::from(width).saturating_sub(line.width());
    let mut col = 0;
    let mut fits = 0;
    for (i, g) in text.grapheme_indices(true) {
        col += if g == "\t" { 4 } else { g.width() };
        if col > width || g == "\n" {
            push_text(line, &text[..fits], color);
            line.push_span("…".fg(color));
            return;
        }
        if col < width {
            fits = i + g.len();
        }
    }
    push_text(line, text, color);
}
