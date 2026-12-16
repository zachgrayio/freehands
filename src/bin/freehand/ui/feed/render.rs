//! Row layout, wrapped viewport cache and scroll anchoring.
use super::{Feed, Kind, Row, Scroll};
use crate::ui::{prompt::Slash, theme::Palette};
use clap::ValueEnum;
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};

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
                _ => p.text,
            });
            text.push_span(span);
        }
        let mut style = Style::new().fg(p.text);
        let prefix = match self.kind {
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
        "?  Shortcuts    Esc  Cancel    Ctrl+C  Stop / 2× quit    Ctrl+Q  Quit".fg(p.muted),
    ));
    Text::from(lines)
}

/// Positions are screen rows, not logical lines. `None` follows new output.
#[derive(Default)]
pub(super) struct Viewport {
    top: Option<usize>,
    width: u16,
    height: usize,
    // Cumulative wrapped row ends. The feed is append-only between resets.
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

impl Viewport {
    fn total(&self) -> usize {
        self.ends.last().copied().unwrap_or(0)
    }
    fn bottom(&self) -> usize {
        self.total().saturating_sub(self.height)
    }
    fn scroll(&mut self, movement: Scroll) {
        let bottom = self.bottom();
        let top = self.top.unwrap_or(bottom);
        let page = self.height.saturating_sub(1).max(1);
        let next = match movement {
            Scroll::Lines(n) => top.saturating_add_signed(n),
            Scroll::PageUp => top.saturating_sub(page),
            Scroll::PageDown => top.saturating_add(page),
            Scroll::First => 0,
            Scroll::Latest => bottom,
        };
        self.top = (next < bottom).then_some(next);
    }
    fn position(&self, top: usize) -> (usize, usize) {
        let index = self.ends.partition_point(|&end| end <= top);
        let start = if index == 0 { 0 } else { self.ends[index - 1] };
        (index, top - start)
    }
    fn update(&mut self, lines: &[Row], area: Rect, p: Palette) {
        let mut anchor = None;
        if self.width != area.width {
            anchor = self.top.map(|top| self.position(top));
            self.ends.clear();
            self.width = area.width;
        }
        self.height = area.height as usize;
        for row in &lines[self.ends.len()..] {
            let (prefix, body) = row.view(p, area.width);
            let width = area.width.saturating_sub(prefix.width() as u16);
            let count = body.line_count(width).max(1);
            self.ends.push(self.total() + count);
        }
        if let Some((index, cut)) = anchor {
            let start = if index == 0 { 0 } else { self.ends[index - 1] };
            self.top = Some((start + cut).min(self.ends[index] - 1));
        }
        if self.top.is_some_and(|t| t >= self.bottom()) {
            self.top = None
        }
    }
}

impl Feed {
    pub fn draw(&mut self, f: &mut Frame, area: Rect, p: Palette) {
        if area.is_empty() {
            return;
        }
        let view = &mut self.viewport;
        view.update(&self.lines, area, p);
        let top = view.top.unwrap_or_else(|| view.bottom());
        let (first, mut cut) = view.position(top);
        let mut y = area.y;
        for (index, row) in self.lines.iter().enumerate().skip(first) {
            if y >= area.bottom() {
                break;
            }
            let (prefix, body) = row.view(p, area.width);
            let kind = row.kind;
            let height = (view.ends[index] - top - (y - area.y) as usize)
                .min((area.bottom() - y) as usize) as u16;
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
            y += height;
            cut = 0;
        }
    }
    pub fn scroll(&mut self, movement: Scroll) {
        self.viewport.scroll(movement)
    }
    pub fn is_scrolled(&self) -> bool {
        self.viewport.top.is_some()
    }
}
