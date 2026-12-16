//! Live message filtering. Keep the full viewport (including its scroll anchor)
//! intact and project matches onto its already measured, wrapped rows.
use super::{Feed, Message, Row, Scroll, render::Viewport};
use crate::ui::theme::Palette;
use memchr::memmem::Finder;
use ratatui::prelude::*;
use ratatui_textarea::TextArea;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(in crate::ui) struct Search {
    pub editor: TextArea<'static>,
    query: String,
    needle: String,
    // One lowercase string per message, only while search is open. Index the
    // displayed text so a phrase can cross Markdown or syntax style spans.
    text: Vec<String>,
    indexed: usize,
    hits: Vec<Hit>,
    width: u16,
    top: Option<usize>,
}

struct Hit {
    message: usize,
    end: usize,
}

impl Search {
    pub fn count(&self) -> usize {
        self.hits.len()
    }
    fn total(&self) -> usize {
        self.hits.last().map_or(0, |h| h.end)
    }
    pub(super) fn scroll(&mut self, movement: Scroll, height: u16) {
        self.top = movement.apply(self.top, self.total(), height);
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
                .retain(|h| finder.find(self.text[h.message].as_bytes()).is_some());
        } else {
            self.hits.clear();
            self.hits
                .extend(self.text.iter().enumerate().filter_map(|(message, text)| {
                    finder
                        .find(text.as_bytes())
                        .map(|_| Hit { message, end: 0 })
                }));
        }
        self.top = None;
        self.needle = next;
        self.query.clone_from(input);
        true
    }
    pub(super) fn update(&mut self, messages: &[Message], rows: &[Row], view: &Viewport) {
        let end = messages.last().map_or(0, |m| m.rows.end);
        let changed = self.refilter();
        let resized = self.width != view.area.width;
        if !changed && !resized && self.indexed == end {
            return;
        }
        self.width = view.area.width;
        // New rows can extend the last message, or start a new one. An
        // already matched message only needs its wrapped height updated.
        let mut measured = if changed || resized {
            0
        } else {
            self.hits.len()
        };
        let finder = Finder::new(&self.needle);
        let first = messages.partition_point(|m| m.rows.end <= self.indexed);
        self.text.resize_with(messages.len(), String::new);
        for (message, m) in messages.iter().enumerate().skip(first) {
            let text = &mut self.text[message];
            let start = text.len();
            append_rows(text, &rows[m.rows.start.max(self.indexed)..m.rows.end]);
            if self.hits.last().is_some_and(|h| h.message == message) {
                measured = measured.saturating_sub(1);
            } else if finder.find(&text.as_bytes()[start..]).is_some() {
                self.hits.push(Hit { message, end: 0 });
            }
        }
        self.indexed = end;
        let mut total = self.hits[..measured].last().map_or(0, |h| h.end);
        for hit in &mut self.hits[measured..] {
            let range = &messages[hit.message].rows;
            total += view.start(range.end) - view.start(range.start);
            hit.end = total;
        }
        if self
            .top
            .is_some_and(|t| t >= total.saturating_sub(view.area.height as usize))
        {
            self.top = None;
        }
    }

    pub(super) fn highlighter(&self) -> Option<Highlighter<'_>> {
        (!self.needle.is_empty()).then(|| Highlighter {
            finder: Finder::new(&self.needle),
            text: String::new(),
            cells: Vec::new(),
        })
    }

    pub(super) fn visible<'a>(
        &'a self,
        messages: &'a [Message],
        view: &Viewport,
    ) -> (impl Iterator<Item = usize> + 'a, usize) {
        let top = self
            .top
            .unwrap_or_else(|| self.total().saturating_sub(view.area.height as usize));
        let first = self.hits.partition_point(|h| h.end <= top);
        let mut hits = self.hits[first..]
            .iter()
            .map(|h| messages[h.message].rows.clone());
        let mut rows = hits.next().unwrap_or_default();
        let mut cut = 0;
        if !rows.is_empty() {
            let before = self.hits[..first].last().map_or(0, |h| h.end);
            (rows.start, cut) = view.position(view.start(rows.start) + top - before);
        }
        (rows.chain(hits.flatten()), cut)
    }
}

fn append_rows(text: &mut String, rows: &[Row]) {
    let start = text.len();
    for row in rows {
        if !text.is_empty() {
            text.push('\n');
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
