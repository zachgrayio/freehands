//! Row layout, wrapped viewport cache and scroll anchoring.
use super::{Feed, Fold, Kind, Row, Scroll};
use crate::ui::{DOT, prompt::Slash, theme::Palette};
use clap::ValueEnum;
mod cache;
mod layout;
#[cfg(test)]
mod tests;
pub(super) use layout::{Viewport, Window};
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
                let mut divider = Line::from(vec![
                    "── ".fg(p.edge),
                    format!("{DOT} Resumed").fg(p.good).bold(),
                ]);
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
    lines.push(Line::from(
        "F3  Search   ?  Keys   Esc  Cancel   Ctrl+C  Stop / 2× quit   Ctrl+Q  Quit".fg(p.muted),
    ));
    Text::from(lines)
}

impl Row {
    fn paint(&self, f: &mut Frame, area: Rect, cut: usize, p: Palette) -> u16 {
        let Rect { y, height, .. } = area;
        let (prefix, body) = self.view(p, area.width);
        let indent = (prefix.width() as u16).min(area.width);
        if matches!(self.kind, Kind::User | Kind::Continuation) {
            f.buffer_mut().set_style(area, Style::new().bg(p.panel));
        }
        if matches!(self.kind, Kind::Branch | Kind::Rail) {
            for dy in 0..height {
                f.render_widget(" │".fg(p.edge), Rect::new(area.x, y + dy, indent, 1));
            }
        }
        if cut == 0 {
            f.render_widget(prefix, Rect::new(area.x, y, indent, 1))
        }
        let rect = Rect::new(area.x + indent, y, area.width - indent, height);
        let body = body.scroll((cut.min(u16::MAX as usize) as u16, 0));
        f.render_widget(body, rect);
        indent
    }
}

impl Feed {
    pub fn click(&mut self, pos: Position) -> Option<(&freehand::session::undo::Restore, bool)> {
        let view = &mut self.viewport;
        if !view.area.contains(pos) || self.selected.is_some() || self.search.is_some() {
            return None;
        }
        let y = pos.y - view.area.y;
        let segment = view.visible.iter().find(|s| y < s.offset + s.height)?;
        let index = segment.index;
        let offset = segment.cut + usize::from(y - segment.offset);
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
            view.pin();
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
        let search = self
            .search
            .as_deref_mut()
            .map(|s| s.update(&self.messages, &self.lines));
        let jump = view.update(&self.lines, &mut self.folds, area, p, search);
        let mut highlight = self.search.as_deref().and_then(|s| s.highlighter());
        // On a page jump the rows are usually cold. Paint directly until
        // movement slows down. Search and selection are painted on top of
        // the cells, never into the cached copy.
        let cache = !jump;
        if cache {
            view.cache.configure(area, p);
        }
        let mut selected = None;
        let mut end = 0;
        for segment in &view.visible {
            let layout::Segment {
                index,
                cut,
                offset,
                height,
            } = *segment;
            let row = &self.lines[index];
            let mut y = area.y + offset;
            // Keep the selection border clear of adjacent messages.
            if let Some(rows) = selection {
                if index < rows.start {
                    y -= 1;
                } else if index >= rows.end {
                    y += 1;
                } else {
                    selected.get_or_insert(offset);
                    end = offset + height;
                }
            }
            let rect = Rect::new(area.x, y, area.width, height);
            if let Kind::Fold(id) = row.kind {
                self.folds[id].draw(f, rect, cut, p);
                continue;
            }
            let indent = if cache {
                view.cache
                    .paint(f, rect, index, cut, |f| row.paint(f, rect, cut, p))
            } else {
                row.paint(f, rect, cut, p)
            };
            if let Some(highlight) = &mut highlight {
                let body = Rect::new(area.x + indent, y, area.width - indent, height);
                highlight.paint(f.buffer_mut(), body, p);
            }
        }
        if let Some(first) = selected {
            let border = Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(p.accent);
            f.render_widget(
                border,
                Rect::new(
                    area.x - 1,
                    area.y + first - 1,
                    area.width + 2,
                    end - first + 2,
                ),
            );
        }
    }
    pub fn scroll(&mut self, movement: Scroll) {
        let window = match &mut self.search {
            Some(search) => &mut search.window,
            None => &mut self.viewport.window,
        };
        window.scroll(movement, self.viewport.area.height);
    }
    pub fn is_scrolled(&self) -> bool {
        self.viewport.window.scrolled()
    }
}
