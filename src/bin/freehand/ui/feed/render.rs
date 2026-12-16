//! Row layout, wrapped viewport cache and scroll anchoring.
use super::{Feed, Fold, Kind, Row, Scroll};
use crate::ui::{prompt::Slash, theme::Palette};
use clap::ValueEnum;
use itertools::Either;
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Paragraph, Wrap},
};
use std::ops::Range;

impl Row {
    fn view(&self, p: Palette, width: u16) -> (Line<'static>, Paragraph<'_>) {
        let mut text = Line::default().style(self.line.style);
        text.alignment = self.line.alignment;
        text.spans.reserve(self.line.spans.len());
        for source in &self.line.spans {
            let mut span = Span::styled(source.content.as_ref(), source.style);
            span.style.fg = span.style.fg.map(|c| match c {
                Color::Cyan => p.code,
                Color::Blue => p.accent,
                Color::DarkGray => p.muted,
                Color::Green => p.good,
                Color::Red => p.error,
                // Base16 Ocean token colors from tui-markdown. Keep the
                // cached syntax roles legible on light and dark palettes.
                Color::Rgb(180, 142, 173) => p.accent,
                Color::Rgb(163, 190, 140) => p.good,
                Color::Rgb(208, 135, 112) | Color::Rgb(235, 203, 139) => p.warn,
                Color::Rgb(191, 97, 106) => p.error,
                Color::Rgb(101, 115, 126) => p.muted,
                Color::Rgb(143, 161, 179) | Color::Rgb(150, 181, 180) => p.text,
                Color::Rgb(..) => p.code,
                _ => p.text,
            });
            text.push_span(span);
        }
        let mut style = Style::new().fg(p.text);
        let prefix = match self.kind {
            Kind::Fold(_) => unreachable!("folds have their own layout"),
            Kind::Resume => {
                let mut divider = Line::from(vec!["── ".fg(p.edge), "● Resumed".fg(p.good).bold()]);
                for field in &self.line.spans {
                    if divider.width() + field.width() + 6 > width as usize {
                        continue;
                    }
                    divider.push_span(" · ".fg(p.muted));
                    divider.push_span(field.content.as_ref().fg(p.muted));
                }
                let remaining = (width as usize).saturating_sub(divider.width() + 1);
                if remaining > 0 {
                    divider.push_span(format!(" {}", "─".repeat(remaining)).fg(p.edge));
                }
                return (Line::default(), Paragraph::new(divider));
            }
            Kind::Help => {
                return (
                    Line::default(),
                    Paragraph::new(command_sheet(width, p)).wrap(Wrap { trim: false }),
                );
            }
            Kind::Heading => {
                style = style.bold();
                ""
            }
            Kind::Muted => {
                style = style.fg(p.muted);
                ""
            }
            Kind::User => " ▸ ",
            Kind::Continuation => "   ",
            Kind::Branch => " │─ ",
            Kind::Rail => " │  ",
            Kind::Done => {
                style = style.fg(p.muted);
                " ╰─ "
            }
            Kind::Error => {
                style = style.fg(p.error);
                " ! "
            }
            Kind::Body => "  ",
        };
        let prefix_color = if matches!(self.kind, Kind::User) {
            p.accent
        } else {
            p.edge
        };
        (
            Line::from(prefix.fg(prefix_color)),
            Paragraph::new(text).style(style).wrap(Wrap { trim: false }),
        )
    }
}

fn command_sheet(width: u16, p: Palette) -> Text<'static> {
    let mut lines = Vec::new();
    let cols = if width >= 76 { 2 } else { 1 };
    let commands = Slash::value_variants();
    for group in
        commands.split_inclusive(|cmd| matches!(cmd, Slash::Thinking | Slash::Trust | Slash::Quit))
    {
        if !lines.is_empty() {
            lines.push(Line::default())
        }
        let title = match group[0] {
            Slash::Help => "Conversation",
            Slash::Model => "Preferences",
            _ => "Workspace & sessions",
        };
        lines.push(Line::from(title.fg(p.text).bold()));
        for pair in group.chunks(cols) {
            let mut line = Line::default();
            for &cmd in pair {
                if line.width() > 0 {
                    line.push_span(" ".repeat((width as usize / 2).saturating_sub(line.width())))
                }
                line.push_span(format!("  /{:<10}", cmd.name()).fg(p.accent).bold());
                line.push_span(cmd.description().fg(p.muted));
            }
            lines.push(line);
        }
    }
    lines.push(Line::default());
    lines.push(Line::from(
        "F3  Search   ?  Keys   Esc  Cancel   Ctrl+C  Stop / 2× quit   Ctrl+Q  Quit".fg(p.muted),
    ));
    Text::from(lines)
}

/// Positions are screen rows, not logical lines. `None` follows new output.
#[derive(Default)]
pub(super) struct Viewport {
    top: Option<usize>,
    pub(super) area: Rect,
    pub(super) reveal: Option<(Range<usize>, usize)>,
    // Cumulative wrapped row ends. Disclosures invalidate the affected suffix.
    ends: Vec<usize>,
    // Wrapping a long line to skip its first several thousand rows can
    // dominate each redraw. Cache just the visible cells of one such line.
    clipped: Option<Clipped>,
}
#[derive(PartialEq)]
struct ClipKey {
    index: usize,
    cut: usize,
    palette: Palette,
    rect: Rect,
}
struct Clipped {
    key: ClipKey,
    cells: Buffer,
}
impl Clipped {
    fn capture(key: ClipKey, frame: &Buffer) -> Self {
        let mut cells = Buffer::empty(key.rect);
        Self::copy(key.rect, frame, &mut cells);
        Self { key, cells }
    }
    fn copy_to(&self, frame: &mut Buffer) {
        Self::copy(self.key.rect, &self.cells, frame);
    }
    fn copy(rect: Rect, source: &Buffer, target: &mut Buffer) {
        let width = usize::from(rect.width);
        for row in rect.rows() {
            let src = source.index_of(row.x, row.y);
            let dst = target.index_of(row.x, row.y);
            target.content[dst..dst + width].clone_from_slice(&source.content[src..src + width]);
        }
    }
}

impl Scroll {
    pub(super) fn apply(self, top: Option<usize>, total: usize, height: u16) -> Option<usize> {
        let bottom = total.saturating_sub(height as usize);
        let top = top.unwrap_or(bottom);
        let page = height.saturating_sub(1).max(1) as usize;
        let next = match self {
            Scroll::Lines(n) => top.saturating_add_signed(n),
            Scroll::PageUp => top.saturating_sub(page),
            Scroll::PageDown => top.saturating_add(page),
            Scroll::First => 0,
            Scroll::Latest => bottom,
        };
        (next < bottom).then_some(next)
    }
}

impl Viewport {
    fn total(&self) -> usize {
        self.ends.last().copied().unwrap_or(0)
    }
    fn bottom(&self) -> usize {
        self.total().saturating_sub(self.area.height as usize)
    }
    pub(super) fn position(&self, top: usize) -> (usize, usize) {
        let index = self.ends.partition_point(|&end| end <= top);
        (index, top - self.start(index))
    }
    pub(super) fn invalidate(&mut self, index: usize) {
        self.ends.truncate(index);
    }
    pub(super) fn start(&self, i: usize) -> usize {
        if i == 0 { 0 } else { self.ends[i - 1] }
    }
    fn update(&mut self, lines: &[Row], folds: &mut [Fold], area: Rect, p: Palette) {
        let mut anchor = None;
        if self.area.width != area.width {
            anchor = self
                .top
                .filter(|&top| top < self.total())
                .map(|top| self.position(top));
            self.ends.clear();
        }
        self.area = area;
        for row in &lines[self.ends.len()..] {
            let count = if let Kind::Fold(id) = row.kind {
                folds[id].layout(area.width)
            } else {
                let (prefix, body) = row.view(p, area.width);
                let width = area.width.saturating_sub(prefix.width() as u16);
                body.line_count(width).max(1)
            };
            self.ends.push(self.total() + count);
        }
        if let Some((index, cut)) = anchor {
            self.top = Some((self.start(index) + cut).min(self.ends[index] - 1));
        }
        if let Some((range, offset)) = self.reveal.take() {
            let start = self.start(range.start) + offset;
            let end = self.start(range.end);
            let top = self.top.unwrap_or_else(|| self.bottom());
            let latest = end.saturating_sub(area.height as usize);
            self.top = Some(top.max(latest).min(start));
        }
    }
}

impl Feed {
    pub fn click(&mut self, pos: Position) -> Option<(&freehand::session::undo::Restore, bool)> {
        let view = &mut self.viewport;
        if !view.area.contains(pos) || self.selected.is_some() || self.search.is_some() {
            return None;
        }
        let top = view.top.unwrap_or_else(|| view.bottom());
        let (index, offset) = view.position(top + (pos.y - view.area.y) as usize);
        let Kind::Fold(id) = self.lines.get(index)?.kind else {
            return None;
        };
        let fold = &mut self.folds[id];
        let x = pos.x - view.area.x;
        if fold.action(offset, x, view.area.width).is_some() {
            let (action, inline) = fold.action(offset, x, view.area.width)?;
            return match action {
                super::fold::Action::Undo(restore) => Some((restore, inline)),
                super::fold::Action::Rejected => None,
            };
        }
        if let Some(anchor) = fold.toggle(offset, x, view.area.width) {
            view.top = Some(top);
            view.reveal = Some((index..index + 1, anchor));
            view.invalidate(index);
        }
        None
    }
    pub fn select(&mut self, step: isize) {
        let Some(last) = self.messages.len().checked_sub(1) else {
            return;
        };
        let i = self
            .selected
            .map_or(last, |i| i.saturating_add_signed(step).min(last));
        self.selected = Some(i);
        self.viewport.reveal = Some((self.messages[i].rows.clone(), 0));
    }
    pub fn selected(&self) -> Option<&str> {
        self.selected.map(|i| self.messages[i].source.as_str())
    }
    pub fn deselect(&mut self) {
        self.selected = None;
        self.viewport.reveal = None;
        self.scroll(Scroll::Latest);
    }
    pub fn draw(&mut self, f: &mut Frame, area: Rect, p: Palette) {
        let view = &mut self.viewport;
        let selection = self
            .selected
            .filter(|_| area.width > 4 && area.height > 2)
            .map(|index| &self.messages[index].rows);
        let area = if selection.is_some() {
            area.inner(Margin::new(1, 1))
        } else {
            area
        };
        if area.is_empty() {
            view.area = Rect::default();
            return;
        }
        view.update(&self.lines, &mut self.folds, area, p);
        if self.search.is_none() && view.top.is_some_and(|t| t >= view.bottom()) {
            view.top = None;
        }
        let top = view.top.unwrap_or_else(|| view.bottom());
        let (indices, mut cut, mut highlight) = if let Some(search) = &mut self.search {
            search.update(&self.messages, &self.lines, view);
            let (rows, cut) = search.visible(&self.messages, view);
            (Either::Left(rows), cut, search.highlighter())
        } else {
            let (first, cut) = view.position(top);
            (Either::Right(first..self.lines.len()), cut, None)
        };
        let mut offset = 0;
        for index in indices {
            if offset >= area.height {
                break;
            }
            let row = &self.lines[index];
            let kind = row.kind;
            let height = (view.ends[index] - view.start(index) - cut)
                .min((area.height - offset) as usize) as u16;
            // Use the reserved margins to make space for the border without
            // painting over the preceding and following messages.
            let mut y = area.y + offset;
            if let Some(rows) = selection {
                if index < rows.start {
                    y -= 1;
                }
                if index >= rows.end {
                    y += 1;
                }
            }
            offset += height;
            if let Kind::Fold(id) = kind {
                self.folds[id].draw(f, Rect::new(area.x, y, area.width, height), cut, p);
                cut = 0;
                continue;
            }
            let (prefix, body) = row.view(p, area.width);
            let indent = (prefix.width() as u16).min(area.width);
            if matches!(kind, Kind::User | Kind::Continuation) {
                f.buffer_mut().set_style(
                    Rect::new(area.x, y, area.width, height),
                    Style::new().bg(p.panel),
                );
            }
            if matches!(kind, Kind::Branch | Kind::Rail) {
                for dy in 0..height {
                    f.render_widget(" │".fg(p.edge), Rect::new(area.x, y + dy, indent, 1));
                }
            }
            if cut == 0 {
                f.render_widget(prefix, Rect::new(area.x, y, indent, 1))
            }
            let rect = Rect::new(area.x + indent, y, area.width - indent, height);
            let body = body.scroll((cut.min(u16::MAX as usize) as u16, 0));
            if cut >= 128
                && !rect.is_empty()
                && usize::from(rect.width) * usize::from(height) <= 8192
            {
                // The feed is append-only. A previously clipped row cannot
                // change in place, even as more rows arrive below it.
                let key = ClipKey {
                    index,
                    cut,
                    palette: p,
                    rect,
                };
                if let Some(cache) = &view.clipped
                    && cache.key == key
                {
                    cache.copy_to(f.buffer_mut());
                } else {
                    f.render_widget(body, rect);
                    view.clipped = Some(Clipped::capture(key, f.buffer_mut()));
                }
            } else {
                f.render_widget(body, rect);
            }
            if let Some(highlight) = &mut highlight {
                highlight.paint(f.buffer_mut(), rect, p);
            }
            cut = 0;
        }
        if let Some(rows) = selection {
            let visible = |i| view.start(i).saturating_sub(top).min(area.height as usize) as u16;
            let (first, last) = (visible(rows.start), visible(rows.end));
            if first < last {
                let border = Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(p.accent);
                f.render_widget(
                    border,
                    Rect::new(
                        area.x - 1,
                        area.y + first - 1,
                        area.width + 2,
                        last - first + 2,
                    ),
                );
            }
        }
    }
    pub fn scroll(&mut self, movement: Scroll) {
        let view = &mut self.viewport;
        if let Some(search) = &mut self.search {
            search.scroll(movement, view.area.height);
        } else {
            view.top = movement.apply(view.top, view.total(), view.area.height);
        }
    }
    pub fn is_scrolled(&self) -> bool {
        self.viewport.top.is_some()
    }
}
