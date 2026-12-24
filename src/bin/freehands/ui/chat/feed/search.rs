//! Maintain a searchable text index, but measure only visible matches.
use super::{Feed, Message, Row, render::Window};
use crate::ui::shared::theme::Palette;
use memchr::memmem::Finder;
use ratatui::prelude::*;
use ratatui_textarea::TextArea;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(in crate::ui::chat) struct Search {
    pub editor: TextArea<'static>,
    query: String,
    needle: String,
    // One lowercase string per message, only while search is open. Index the
    // displayed text so a phrase can cross Markdown or syntax style spans.
    text: Vec<String>,
    indexed: usize,
    hits: Vec<usize>,
    rows: Vec<usize>,
    pub(super) window: Window,
}

impl Search {
    pub fn count(&self) -> usize {
        self.hits.len()
    }
    // Extending a query can only remove hits. Deletion or replacement can
    // also restore messages, so it needs a pass over the complete index.
    fn refilter(&mut self) -> bool {
        let input = &self.editor.lines()[0];
        if *input == self.query {
            return false;
        }
        let next = input.to_lowercase();
        let finder = Finder::new(&next);
        if next.starts_with(&self.needle) {
            self.hits
                .retain(|h| finder.find(self.text[*h].as_bytes()).is_some());
        } else {
            self.hits.clear();
            self.hits.extend(
                self.text
                    .iter()
                    .enumerate()
                    .filter_map(|(message, text)| finder.find(text.as_bytes()).map(|_| message)),
            );
        }
        self.window = Window::default();
        self.needle = next;
        self.query.clone_from(input);
        true
    }
    pub(super) fn update(&mut self, messages: &[Message], rows: &[Row]) -> (&[usize], &mut Window) {
        if self.refilter() {
            self.rows.clear();
            for &index in &self.hits {
                let range = &messages[index].rows;
                self.rows.extend(range.start..range.end.min(self.indexed));
            }
        }
        let finder = Finder::new(&self.needle);
        let first = messages.partition_point(|m| m.rows.end <= self.indexed);
        self.text.resize_with(messages.len(), String::new);
        for (message, m) in messages.iter().enumerate().skip(first) {
            let text = &mut self.text[message];
            let start = text.len();
            let added = m.rows.start.max(self.indexed)..m.rows.end;
            append_rows(text, &rows[added.clone()]);
            if self.hits.last() == Some(&message) {
                self.rows.extend(added);
            } else if finder.find(&text.as_bytes()[start..]).is_some() {
                self.hits.push(message);
                self.rows.extend(m.rows.clone());
            }
            self.indexed = m.rows.end;
        }
        (&self.rows, &mut self.window)
    }
    pub(super) fn highlighter(&self) -> Option<Highlighter<'_>> {
        (!self.needle.is_empty()).then(|| Highlighter {
            finder: Finder::new(&self.needle),
            text: String::new(),
            cells: Vec::new(),
        })
    }
}

fn append_rows(text: &mut String, rows: &[Row]) {
    let start = text.len();
    for row in rows {
        if !text.is_empty() {
            text.push('\n');
        }
        if let super::Kind::Diagram(diagram) = &row.kind {
            // Search labels even before the diagram enters the viewport.
            text.push_str(&diagram.source);
        }
        if let super::Kind::Image(image) = &row.kind
            && let Some(svg) = image.svg()
        {
            text.push_str(svg);
        }
        for span in &row.line.spans {
            text.push_str(&span.content);
        }
    }
    if text[start..].is_ascii() {
        text[start..].make_ascii_lowercase();
    } else {
        let lower = text[start..].to_lowercase();
        text.truncate(start);
        text.push_str(&lower);
    }
}

impl Feed {
    pub fn toggle_search(&mut self) {
        if self.search.take().is_none() {
            let mut search = Box::<Search>::default();
            search.editor.set_placeholder_text("Filter messages");
            search.editor.set_cursor_line_style(Default::default());
            self.search = Some(search);
        }
    }
}

// Paint *after* wrapping and clipped-row caching. Work and scratch space are
// bounded by the screen, even for a multi-megabyte line. Map folded UTF-8
// bytes back to the glyph that produced them, not to byte or char columns.
pub(super) struct Highlighter<'a> {
    finder: Finder<'a>,
    text: String,
    cells: Vec<Position>,
}

impl Highlighter<'_> {
    pub(super) fn paint(&mut self, buf: &mut Buffer, rect: Rect, p: Palette) {
        self.text.clear();
        self.cells.clear();
        for row in rect.rows() {
            let mut x = row.x;
            while x < row.right() {
                let pos = Position::new(x, row.y);
                let symbol = buf[pos].symbol();
                if let [ascii] = symbol.as_bytes() {
                    self.text.push(ascii.to_ascii_lowercase() as char);
                } else {
                    self.text
                        .extend(symbol.chars().flat_map(char::to_lowercase));
                }
                self.cells.resize(self.text.len(), pos);
                x = x.saturating_add(symbol.width().max(1) as u16);
            }
            // Word wrapping leaves padding; keep one separator between
            // wrapped words but none inside a hard-wrapped long token.
            let end = self.text.trim_end_matches(' ').len();
            let space = row.bottom() < rect.bottom() && end < self.text.len();
            self.text.truncate(end + usize::from(space));
            self.cells.truncate(self.text.len());
        }
        let style = Style::new().bg(p.warn).fg(p.base);
        for start in self.finder.find_iter(self.text.as_bytes()) {
            for &pos in &self.cells[start..start + self.finder.needle().len()] {
                buf[pos].set_style(style);
            }
        }
    }
}
