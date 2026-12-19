//! One logical feed row per disclosure. Cache byte offsets, not styled rows.
mod diff;
pub(in crate::ui) mod ocaml;
use super::{Feed, Kind, Row, clean};
use crate::ui::theme::Palette;
pub(super) use diff::Action;
use diff::Diff;
use freehands::shell::ToolMode;
use ratatui::prelude::*;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) struct Fold {
    title: String,
    open: bool,
    content: Content,
}

enum Content {
    Diff(Diff),
    Tool {
        titled: bool,
        command: Section,
        output: Option<Section>,
    },
}

#[derive(Default)]
struct Section {
    text: String,
    // Keep collapsed cells cheap, including on long journal replays.
    ocaml: Option<Box<std::sync::OnceLock<ocaml::Cell>>>,
    starts: Vec<usize>,
    full: bool,
    omitted: usize,
}

impl Feed {
    fn fold(&mut self, title: &str, content: Content, open: bool) {
        self.push(Kind::Fold(self.folds.len()), "");
        self.folds.push(Fold {
            title: clean(title),
            open,
            content,
        });
    }
    #[cfg(test)]
    pub fn tool(&mut self, title: &str, command: &str) {
        self.start_tool(String::new(), title, command, ToolMode::Bash);
    }
    pub fn start_tool(&mut self, id: String, title: &str, command: &str, tool: ToolMode) {
        self.end_response();
        // Replay supplies the completed summary, live calls just the title.
        let description = title
            .rsplit_once(" · exit ")
            .map_or(title, |(text, _)| text);
        let titled = !description.trim().is_empty()
            && (command.is_empty()
                || !freehands::session::journal::tool_title(command).eq(description.chars()));
        let mut command = Section::new(command);
        // A final newline is not another command line. Older journals only have output.
        if command.text.ends_with('\n') {
            command.text.pop();
        }
        if command.text.is_empty() {
            command.text.push_str("Details");
        }
        if tool == ToolMode::Ocaml {
            command.ocaml = Some(Box::default());
        }
        self.running.push((id, self.lines.len()));
        self.fold(
            title,
            Content::Tool {
                titled,
                command,
                output: None,
            },
            false,
        );
    }
    pub fn tool_result(&mut self, summary: &str, output: &str) {
        self.finish_tool("", summary, output);
    }
    pub fn end_tools(&mut self) {
        // Cancellation may discard progress events if the UI channel was full.
        self.running.clear();
    }
    pub fn tool_phase(&mut self) {
        self.phase = match self.running.len() {
            0 => "Recording workspace".into(),
            1 => "Running command".into(),
            n => format!("Running {n} commands"),
        };
    }
    pub fn finish_tool(&mut self, call_id: &str, summary: &str, output: &str) {
        let Some(i) = self.running.iter().position(|(id, _)| id == call_id) else {
            return;
        };
        let (_, row) = self.running.swap_remove(i);
        let Kind::Fold(id) = self.lines[row].kind else {
            unreachable!()
        };
        let fold = &mut self.folds[id];
        let Content::Tool { output: result, .. } = &mut fold.content else {
            unreachable!()
        };
        fold.title = clean(summary);
        *result = Some(Section::new(output));
        self.viewport.invalidate(row);
    }
    pub fn diff(&mut self, summary: &str, patch: Arc<String>, open: bool) {
        self.push(Kind::Rail, "");
        self.fold(summary, Content::Diff(Diff::new(patch, false, open)), open);
    }
    pub fn peer_diff(&mut self, title: &str, patch: Arc<String>) {
        self.push(Kind::Rail, "");
        self.fold(title, Content::Diff(Diff::peer(patch)), false);
    }
    pub fn git_update(
        &mut self,
        update: freehands::session::undo::GitUpdate,
        dir: &std::path::Path,
    ) {
        self.push(Kind::Rail, "");
        let title = update.title.clone();
        self.fold(&title, Content::Diff(Diff::git(update, dir)), false);
    }
    pub async fn git_loaded(&mut self) {
        if self.git_loads.is_empty() {
            return std::future::pending().await;
        }
        if let Some(Ok((id, row, result))) = self.git_loads.join_next().await
            && let Some(Fold {
                content: Content::Diff(diff),
                ..
            }) = self.folds.get_mut(id)
        {
            diff.loaded(result);
            self.viewport.invalidate(row);
        }
    }
    pub fn checkpoints(&mut self, saved: freehands::session::undo::Checkpoints) {
        if !saved.is_empty()
            && let Some(Fold {
                content: Content::Diff(diff),
                ..
            }) = self.folds.last_mut()
        {
            diff.checkpoints(saved);
        }
    }
    pub fn reject(&mut self, mut event: freehands::session::undo::Rejection) {
        for (id, fold) in self.folds.iter_mut().enumerate() {
            if let Content::Diff(diff) = &mut fold.content
                && diff.reject(&mut event)
                && let Some(i) = self
                    .lines
                    .iter()
                    .position(|row| matches!(row.kind, Kind::Fold(n) if n == id))
            {
                self.viewport.invalidate(i);
            }
        }
        // Two commands may originally have canceled each other out, so
        // there was no end-of-turn box until one of them was undone.
        if let Some(diff) = event.remaining {
            self.diff("Turn changes", super::plain_patch(diff.text), false);
            self.checkpoints(diff.actions);
        }
    }
    // A running command owns at most one rail, even across repeated saves.
    pub fn inline_diff(&mut self, patch: Arc<String>) {
        if let Some(Row {
            kind: Kind::Fold(id),
            ..
        }) = self.lines.last()
            && let Content::Diff(diff) = &mut self.folds[*id].content
            && diff.inline
        {
            let row = self.lines.len() - 1;
            self.viewport.invalidate(row);
            if patch.is_empty() {
                self.lines.pop();
                self.folds.pop();
                self.viewport.reveal = None;
            } else {
                diff.update(patch);
            }
        } else if !patch.is_empty() {
            self.fold(
                "Edited",
                Content::Diff(Diff::new(patch, true, false)),
                false,
            );
        }
    }
}

impl Fold {
    pub(super) fn layout(&mut self, width: u16) -> usize {
        match &mut self.content {
            Content::Diff(diff) => diff.layout(width),
            Content::Tool {
                command,
                output,
                titled,
            } => {
                let header = usize::from(*titled);
                if !self.open {
                    return header + 1;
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
        loads: &mut tokio::task::JoinSet<(usize, usize, anyhow::Result<Arc<String>>)>,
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
            } => {
                let header = usize::from(*titled);
                if offset <= header {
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
        let (command, output, header) = match &self.content {
            Content::Diff(diff) => return diff.draw(f, rect, cut, p, &self.title),
            Content::Tool {
                command,
                output,
                titled,
            } => (command, output, usize::from(*titled)),
        };
        for (i, row) in (cut..).zip(rect.rows()) {
            let mut line = Line::from(" │  ".fg(p.edge));
            if i < header {
                line.push_span(self.title.as_str().fg(p.muted));
            } else if i == header && (!self.open || !command.full) {
                let arrow = if self.open { "  ▾ " } else { "  ▸ " };
                line.push_span(arrow.fg(p.muted));
                preview_line(&mut line, &command.text, row.width, p.muted);
            } else if i < header + command.height() {
                line.push_span(if i == header { "  ▾ " } else { "    " }.fg(p.muted));
                command.draw(&mut line, i - header, p);
            } else if let Some(out) = output {
                line.push_span("    ");
                let offset = i - header - command.height();
                if offset == 0 {
                    line.push_span("Output".fg(p.text).bold());
                    if header == 0
                        && let Some(at) = self.title.rfind(" · exit ")
                    {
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
            let cell = cell.get_or_init(|| ocaml::Cell::new(&self.text));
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

fn push_text<'a>(line: &mut Line<'a>, text: &'a str, color: Color) {
    if text.contains('\t') {
        line.push_span(text.replace('\t', "    ").fg(color));
    } else {
        line.push_span(text.fg(color));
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
