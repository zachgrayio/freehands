//! One logical feed row per disclosure. Cache byte offsets, not styled rows.
mod diff;
mod status;
use status::Status;
mod updates;

use super::{Feed, Kind, Row, clean};
use crate::ui::shared::theme::Palette;
use crate::ui::shared::{push_text, syntax};
pub(super) use diff::Action;
use diff::Diff;
use ratatui::prelude::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct Fold {
    title: String,
    open: bool,
    content: Content,
    // Stable row IDs let in-flight completions and Undo target the same
    // fold even when earlier tasks are hidden. Only the first draws a link.
    pub(super) earlier: Option<usize>,
}

enum Content {
    Diff(Diff),
    Tool {
        titled: bool,
        status: Status,
        command: Section,
        output: Option<Section>,
    },
}

#[derive(Default)]
struct Section {
    text: String,
    // Keep collapsed cells cheap, including on long journal replays.
    ocaml: Option<Box<std::sync::OnceLock<syntax::Cell>>>,
    starts: Vec<usize>,
    full: bool,
    omitted: usize,
}

impl Fold {
    pub(super) fn layout(&mut self, width: u16) -> usize {
        if let Some(count) = self.earlier {
            return usize::from(count != 0);
        }
        match &mut self.content {
            Content::Diff(diff) => diff.layout(width),
            Content::Tool {
                command,
                output,
                titled,
                ..
            } => {
                let header = usize::from(*titled);
                if !self.open {
                    return 2;
                }
                // The disclosure row is itself the first line of the command.
                command.layout(width.saturating_sub(8), 1);
                if let Some(out) = output {
                    out.layout(width.saturating_sub(10), 3);
                }
                header + 1 + command.height() + output.as_ref().map_or(0, Section::height)
            }
        }
    }

    pub(super) fn action(&self, row: usize, x: u16, width: u16) -> Option<(&Action, bool)> {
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
        match &mut self.content {
            Content::Diff(diff) => return diff.toggle(offset, x, width),
            Content::Tool {
                command,
                output,
                titled,
                ..
            } => {
                let header = usize::from(*titled);
                if !self.open || offset <= header {
                    command.full = false;
                    if let Some(output) = output {
                        output.full = false;
                    }
                } else {
                    let output_at = header + command.height();
                    let (start, section) = if offset + 1 == output_at {
                        (header, command)
                    } else if offset >= output_at {
                        let out = output.as_mut()?;
                        if offset != output_at && offset != output_at + out.height() {
                            return None;
                        }
                        (output_at, out)
                    } else {
                        return None;
                    };
                    if section.omitted == 0 {
                        return None;
                    }
                    section.full = !section.full;
                    return Some(start);
                }
            }
        }
        self.open = !self.open;
        Some(0)
    }

    pub(super) fn draw(&self, f: &mut Frame, rect: Rect, cut: usize, p: Palette) {
        if let Some(count) = self.earlier {
            f.render_widget(
                Line::from(vec![
                    " │  ".fg(p.edge),
                    format!(
                        "Show {count} earlier task{}",
                        if count == 1 { "" } else { "s" }
                    )
                    .fg(p.accent)
                    .underlined(),
                ]),
                rect,
            );
            return;
        }
        let (command, output, header, status) = match &self.content {
            Content::Diff(diff) => return diff.draw(f, rect, cut, p, &self.title),
            Content::Tool {
                command,
                output,
                titled,
                status,
            } => (command, output, usize::from(*titled), status),
        };
        for (i, mut row) in (cut..).zip(rect.rows()) {
            let mut line = Line::from(" │  ".fg(p.edge));
            let (title, exit) = self
                .title
                .rsplit_once(" · exit ")
                .map_or((self.title.as_str(), None), |(title, exit)| {
                    (title, Some(exit))
                });
            // Full source uses the entire measured width; don't obscure text.
            if i < 2 && (!self.open || i < header) {
                status.draw(f, &mut row, &mut line, i, p);
            }
            if i < header {
                preview_line(&mut line, title, row.width, p.muted);
            } else if i == header && (!self.open || !command.full) {
                let arrow = if self.open { "  ▾ " } else { "  ▸ " };
                line.push_span(arrow.fg(p.muted));
                let suffix = exit
                    .filter(|_| i == 1 && !self.open)
                    .map(|s| format!(" · exit {s}"))
                    .unwrap_or_default();
                let width = row.width.saturating_sub(suffix.width() as u16);
                preview_line(&mut line, &command.text, width, p.muted);
                line.push_span(suffix.fg(p.muted));
            } else if !self.open {
                if let Some(exit) = exit {
                    line.push_span(format!("    exit {exit}").fg(p.muted));
                }
            } else if i < header + command.height() {
                line.push_span(if i == header { "  ▾ " } else { "    " }.fg(p.muted));
                command.draw(&mut line, i - header, p);
            } else if let Some(out) = output {
                line.push_span("    ");
                let offset = i - header - command.height();
                if offset == 0 {
                    line.push_span("Output".fg(p.text).bold());
                    if let Some(at) = self.title.rfind(" · exit ") {
                        line.push_span(self.title[at..].fg(p.muted));
                    }
                    if out.text.is_empty() {
                        line.push_span(" · not recorded".fg(p.muted));
                    }
                } else {
                    line.push_span("  ");
                    out.draw(&mut line, offset - 1, p);
                }
            } else {
                line.push_span("    Output · running…".fg(p.muted));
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
        if let Some(cell) = &self.ocaml {
            let cell = cell.get_or_init(|| syntax::Cell::new(&self.text));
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
        } else if let Some(cell) = self.ocaml.as_ref().and_then(|c| c.get()) {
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
