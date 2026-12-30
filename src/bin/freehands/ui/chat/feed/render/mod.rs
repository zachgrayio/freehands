//! Row layout, wrapped viewport cache and scroll anchoring.
use super::{Feed, Fold, Kind, Row, Scroll};
use crate::ui::chat::{
    DOT,
    prompt::{Files, Slash},
    theme::Palette,
};
use clap::ValueEnum;
use std::sync::Arc;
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

mod mark {
    include!("../../../../../../../icons/mark.rs");
}

fn banner_mark(row: usize, p: Palette, width: u16) -> Line<'static> {
    if width < 48 {
        return Line::default();
    }
    // Python FreeHand's sunset spectrum, reversed and sampled at 12 columns, plus the exponent.
    let colors = if p == crate::ui::shared::theme::Theme::Paper.palette()
        || p == crate::ui::shared::theme::Theme::Light.palette()
    {
        [
            0x0fa3d6, 0x237fe7, 0x3f5ff1, 0x6643f2, 0x9a38d6, 0xca33b2, 0xe43988, 0xec3a5e,
            0xec3f37, 0xe95d19, 0xe17908, 0xd49400, 0xce8a00, 0xca8100, 0xc67c00, 0xbf7200,
        ]
    } else {
        mark::SUNSET
    };
    let mut mark = Line::default();
    for (cell, color) in mark::FH[row].chars().zip(colors) {
        mark.push_span(cell.to_string().fg(Color::from_u32(color)));
    }
    mark.push_span("  ");
    mark
}

impl Row {
    fn view(&self, p: Palette, width: u16) -> (Line<'static>, Paragraph<'_>) {
        self.layout(p, width, false, None, true)
    }
    fn layout(
        &self,
        p: Palette,
        width: u16,
        link_mask: bool,
        files: Option<&Files>,
        rail: bool,
    ) -> (Line<'static>, Paragraph<'_>) {
        let mut text = Line::default().style(self.line.style);
        text.alignment = self.line.alignment;
        text.spans.reserve(self.line.spans.len());
        for source in &self.line.spans {
            let mut span = Span::styled(source.content.as_ref(), source.style);
            if span.style.add_modifier.contains(Modifier::UNDERLINED) != link_mask {
                span.style.bg = None;
            }
            span.style.fg = span
                .style
                .fg
                .map(|c| crate::ui::shared::markdown::color(c, p));
            if let Some(files) = files
                && !matches!(self.kind, Kind::Banner(_) | Kind::Resume)
                && source.style.bg.is_none()
                && !matches!(source.style.fg, Some(Color::Rgb(..)))
            {
                super::links::project_links(
                    &mut text,
                    source.content.as_ref(),
                    span.style,
                    files,
                    p.accent,
                    link_mask,
                );
            } else {
                text.push_span(span);
            }
        }
        let mut style = Style::new().fg(p.text);
        let prefix = match self.kind {
            Kind::Fold(_) => unreachable!("folds have their own layout"),
            Kind::Resume => {
                let mut divider = Line::from(vec![
                    "── ".fg(p.edge),
                    format!("{DOT} Resumed").fg(p.good).bold(),
                ]);
                // Drop the call count before dropping the model on narrow grids.
                let fields = &self.line.spans;
                let skip_calls = fields.len() >= 2
                    && divider.width() + fields[0].width() + fields[1].width() + 9 > width as usize;
                for field in fields.iter().skip(usize::from(skip_calls)) {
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
            Kind::Banner(row) => {
                let style = if row == 0 {
                    style.bold()
                } else {
                    style.fg(p.muted)
                };
                return (
                    banner_mark(row, p, width),
                    Paragraph::new(text).style(style).wrap(Wrap { trim: false }),
                );
            }
            Kind::User => " ▸ ",
            Kind::Continuation => "   ",
            Kind::Image(ref image) => {
                let prefix = if rail { " │  " } else { "  " };
                return (
                    Line::from(prefix.fg(p.edge)),
                    Paragraph::new(image.fallback())
                        .fg(p.code)
                        .wrap(Wrap { trim: false }),
                );
            }
            Kind::Diagram(ref diagram) => {
                let prefix = if !rail {
                    "  "
                } else if diagram.first {
                    " │─ "
                } else {
                    " │  "
                };
                let body = diagram.text(width.saturating_sub(if rail { 4 } else { 2 }));
                return (
                    Line::from(prefix.fg(p.edge)),
                    Paragraph::new(body).fg(p.code).wrap(Wrap { trim: false }),
                );
            }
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
            Kind::Source(number) => {
                let gutter = if width >= 12 {
                    Line::from(format!("{number:>4}  ").fg(p.muted))
                } else {
                    Line::default()
                };
                return (
                    gutter,
                    Paragraph::new(text).style(style).wrap(Wrap { trim: false }),
                );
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
    for pair in commands.chunks(cols) {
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
    lines.push(Line::from(
        "F1–3 Peers  F4 Search  ? Keys  Esc Cancel  Ctrl+C Stop  Ctrl+Q Quit".fg(p.muted),
    ));
    Text::from(lines)
}

impl Row {
    fn paint(
        &self,
        f: &mut Frame,
        area: Rect,
        cut: usize,
        p: Palette,
        files: Option<&Files>,
        rail: bool,
    ) -> u16 {
        let Rect { y, height, .. } = area;
        let (prefix, body) = self.layout(p, area.width, false, files, rail);
        let indent = (prefix.width() as u16).min(area.width);
        if matches!(self.kind, Kind::User | Kind::Continuation) {
            f.buffer_mut().set_style(area, Style::new().bg(p.panel));
        }
        if rail
            && matches!(
                self.kind,
                Kind::Branch | Kind::Rail | Kind::Diagram(_) | Kind::Image(_)
            )
        {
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
    pub(in crate::ui::chat) fn set_files(&mut self, files: &Arc<Files>) {
        let active = self.images.root.as_deref() == Some(files.root.as_path()) && !files.is_empty();
        let next = active.then_some(files);
        if self.files.as_ref().map(Arc::as_ptr) == next.map(Arc::as_ptr) {
            return;
        }
        self.files = next.cloned();
        // Only colors and click destinations change, not scroll anchors.
        self.viewport.cache = Default::default();
    }

    pub(in crate::ui::chat) fn link_at(&self, pos: Position, p: Palette) -> Option<&str> {
        use unicode_width::UnicodeWidthStr;
        let view = &self.viewport;
        if !view.area.contains(pos) || self.selected.is_some() {
            return None;
        }
        let y = pos.y - view.area.y;
        let segment = view.visible.iter().find(|s| y < s.offset + s.height)?;
        let row = self.lines.get(segment.index)?;
        if let Kind::Image(image) = &row.kind {
            let indent = if self.document.is_some() { 2 } else { 4 };
            let column = (pos.x - view.area.x).checked_sub(indent)?;
            return image
                .link
                .as_deref()
                .filter(|_| column < self.images.width(segment.index));
        }
        if matches!(
            row.kind,
            Kind::Fold(_) | Kind::Banner(_) | Kind::Resume | Kind::Help | Kind::Diagram(_)
        ) || (self.files.is_none() && !row.line.spans.iter().any(|s| s.style.bg.is_some()))
        {
            return None;
        }
        // Let Paragraph do the exact same word wrapping as paint(), including
        // wide glyphs, clipped rows and whitespace. No hit map on hot redraws.
        let (prefix, body) = row.layout(
            p,
            view.area.width,
            true,
            self.files.as_deref(),
            self.document.is_none(),
        );
        let indent = prefix.width() as u16;
        let x = (pos.x - view.area.x).checked_sub(indent)?;
        let rect = Rect::new(0, 0, view.area.width - indent, 1);
        let mut mask = Buffer::empty(rect);
        let cut = segment.cut + usize::from(y - segment.offset);
        body.scroll((cut.min(u16::MAX as usize) as u16, 0))
            .render(rect, &mut mask);
        let mut col = 0;
        while col < rect.width {
            let cell = &mask[(col, 0)];
            col += cell.symbol().width().max(1) as u16;
            if col > x {
                return self.links.get(cell.bg, self.files.as_deref());
            }
        }
        None
    }
    pub fn click(&mut self, pos: Position) -> Option<(&freehands::session::undo::Restore, bool)> {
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
        if self.folds[id].is_group() {
            view.pin();
            view.reveal = Some((index..index + 1, 0));
            self.toggle_tasks(id);
            return None;
        }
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
    pub fn jump_turn(&mut self, turn: usize) {
        if let Some(i) = self
            .messages
            .iter()
            .map(|m| m.rows.start)
            .filter(|i| matches!(self.lines[*i].kind, Kind::User))
            .nth(turn.saturating_sub(1))
        {
            self.search = None;
            self.selected = None;
            self.scroll(Scroll::Latest);
            self.viewport.reveal = Some((i..i + 1, 0));
        }
    }
    pub fn select(&mut self, step: isize) {
        let Some(last) = self.messages.len().checked_sub(1) else {
            return;
        };
        if step > 0 && self.selected == Some(last) {
            self.deselect();
            return;
        }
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
        self.draw_with_handle(f, area, p, Rect::default());
    }
    pub fn draw_with_handle(&mut self, f: &mut Frame, area: Rect, p: Palette, handle: Rect) {
        self.images.begin_frame();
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
        // Live tools can gain resource samples or new child processes between frames.
        for (_, row) in &self.running {
            if let Kind::Fold(id) = self.lines[*row].kind
                && self.folds[id].sync_live()
            {
                view.invalidate(*row);
            }
        }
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
                // Only load Git patches that enter the viewport, not the entire journal.
                self.folds[id].request_git(id, index, &mut self.git_loads);
                self.folds[id].draw(f, rect, cut, p, handle);
                continue;
            }
            let rail = self.document.is_none();
            if let Kind::Image(image) = &row.kind {
                let indent = rect.width.min(if rail { 4 } else { 2 });
                let body = Rect::new(rect.x + indent, y, rect.width - indent, height);
                self.images.request(index, image, body, cut, None);
                if image.height == 0 {
                    row.paint(f, rect, cut, p, None, rail);
                } else if rail {
                    for line in rect.rows() {
                        f.render_widget(" │".fg(p.edge), line);
                    }
                }
                continue;
            }
            let indent = if cache {
                view.cache.paint(f, rect, index, cut, |f| {
                    row.paint(f, rect, cut, p, self.files.as_deref(), rail)
                })
            } else {
                row.paint(f, rect, cut, p, self.files.as_deref(), rail)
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
