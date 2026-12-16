//! Convert journal entries and incremental Markdown into display rows.
mod fold;
mod render;
mod search;
use fold::Fold;
use ratatui::prelude::*;
use render::Viewport;
use std::{ops::Range, time::Instant};

// Parse complete blocks, not individual deltas: an escape can span frames.
pub(crate) fn clean(raw: &str) -> String {
    struct Plain(String);
    impl vte::Perform for Plain {
        fn print(&mut self, ch: char) {
            if !ch.is_control() {
                self.0.push(ch)
            }
        }
        fn execute(&mut self, byte: u8) {
            if matches!(byte, 10 | 9) {
                self.0.push(byte as char)
            }
        }
    }
    let mut text = Plain(String::with_capacity(raw.len()));
    vte::Parser::new().advance(&mut text, raw.as_bytes());
    text.0
}

// Most patches are already plain text. Keep the original allocation, and
// run terminal parsing only for content that needs it.
pub(super) fn plain_patch(raw: std::sync::Arc<String>) -> std::sync::Arc<String> {
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        clean(&raw).into()
    } else {
        raw
    }
}

// Keep the cached spans independent of the active theme. Color the visible
// viewport at draw time so a theme change also updates scrollback.
#[derive(Clone)]
struct FlatMarkdown;
impl tui_markdown::StyleSheet for FlatMarkdown {
    fn heading(&self, _: u8) -> Style {
        Style::new().bold().blue()
    }
    fn heading_marker(&self, _: u8) -> &str {
        ""
    }
    fn code(&self) -> Style {
        Style::new().cyan()
    }
    fn code_block_fence(&self) -> &str {
        ""
    }
    fn link(&self) -> Style {
        Style::new().blue().underlined()
    }
}
#[derive(Clone, Copy)]
enum Kind {
    Body,
    Muted,
    Heading,
    Help,
    Resume,
    Fold(usize),
    User,
    Continuation,
    Branch,
    Rail,
    Done,
    Error,
}
struct Row {
    kind: Kind,
    line: Line<'static>,
}

pub enum Scroll {
    Lines(isize),
    PageUp,
    PageDown,
    First,
    Latest,
}

struct Message {
    rows: Range<usize>,
    source: String,
}

#[derive(Default)]
pub struct Feed {
    folds: Vec<Fold>,
    running: Option<usize>,
    messages: Vec<Message>,
    streaming: bool,
    selected: Option<usize>,
    lines: Vec<Row>,
    viewport: Viewport,
    pub(super) search: Option<Box<search::Search>>,
    partial: String,
    block: String,
    fence: Option<char>,
    pub thinking: bool,
    pub phase: String,
    pub waiting: Option<Instant>,
    pub bytes: usize,
}
impl Feed {
    fn push(&mut self, kind: Kind, line: impl Into<Line<'static>>) {
        self.lines.push(Row {
            kind,
            line: line.into(),
        });
    }
    fn gap(&mut self) {
        if self
            .lines
            .last()
            .is_some_and(|row| !matches!(row.kind, Kind::Body) || row.line.width() > 0)
        {
            self.push(Kind::Body, "")
        }
    }
    pub fn banner(&mut self, model: super::ModelLabel, path: &str, trusted: bool) {
        self.push(
            Kind::Heading,
            Line::from(vec![
                "Freehand  ".bold(),
                concat!("v", env!("CARGO_PKG_VERSION"))
                    .dark_gray()
                    .not_bold(),
            ]),
        );
        self.push(
            Kind::Muted,
            Line::from(vec![model.name.into(), " ".into(), model.effort.white()]),
        );
        self.push(Kind::Muted, clean(path));
        if !trusted {
            self.push(
                Kind::Body,
                "Untrusted folder · skipped project instructions".dark_gray(),
            )
        }
    }
    pub fn resumed(&mut self, model: super::ModelLabel, calls: u64, percent: u64) {
        self.push(Kind::Body, "");
        self.push(
            Kind::Resume,
            Line::from(vec![
                format!("{calls} calls").into(),
                format!("{} {}", model.name, model.effort).into(),
                format!("{percent}%").into(),
            ]),
        );
        self.push(Kind::Body, "");
    }
    pub fn user(&mut self, text: &str) {
        if self.search.is_none() {
            self.scroll(Scroll::Latest);
        }
        self.gap();
        let source = clean(text);
        let start = self.lines.len();
        self.user_rows(&source);
        self.message(start, source, false);
    }
    fn user_rows(&mut self, text: &str) {
        for (i, l) in text.lines().enumerate() {
            self.push(
                if i == 0 {
                    Kind::User
                } else {
                    Kind::Continuation
                },
                l.to_string(),
            );
        }
    }
    pub fn command(&mut self, text: &str) {
        self.scroll(Scroll::Latest);
        self.gap();
        self.user_rows(&clean(text));
        self.gap();
    }
    pub(super) fn showing_help(&self) -> bool {
        self.lines
            .last()
            .is_some_and(|row| matches!(row.kind, Kind::Help))
    }
    pub fn help(&mut self) {
        self.push(Kind::Help, "Commands");
    }
    pub fn line(&mut self, s: impl AsRef<str>) {
        for l in clean(s.as_ref()).lines() {
            if let Some(end) = l.strip_prefix("╰─ ") {
                self.push(Kind::Rail, "");
                self.push(
                    Kind::Done,
                    if end.starts_with('✓') {
                        end.to_string().green()
                    } else {
                        end.to_string().red()
                    },
                );
            } else if l.starts_with("Error:") {
                self.push(Kind::Error, l.to_owned())
            } else {
                let text = l.to_owned();
                self.push(
                    Kind::Body,
                    match l.chars().next() {
                        Some('+') => text.green(),
                        Some('-') => text.red(),
                        Some('@') => text.blue(),
                        _ => text.into(),
                    },
                )
            }
        }
    }
    pub fn note(&mut self, text: &str) {
        self.push(Kind::Rail, "");
        self.push(Kind::Branch, clean(text).dark_gray());
    }
    pub fn markdown(&mut self, s: &str) {
        self.render_markdown(s, false);
    }
    fn message(&mut self, start: usize, source: String, streaming: bool) {
        let end = self.lines.len();
        if streaming
            && self.streaming
            && let Some(last) = self.messages.last_mut()
            && last.rows.end == start
        {
            last.source.push_str(&source);
            last.rows.end = end;
        } else if start < end {
            self.messages.push(Message {
                rows: start..end,
                source,
            });
        }
        self.streaming = streaming;
    }
    fn render_markdown(&mut self, s: &str, streaming: bool) {
        let start = self.lines.len();
        let raw = clean(s);
        let md =
            tui_markdown::from_str_with_options(&raw, &tui_markdown::Options::new(FlatMarkdown));
        let mut first = true;
        for l in md.lines {
            if first && l.width() == 0 {
                continue;
            }
            if first {
                self.push(Kind::Rail, "")
            }
            let mut line = Line::default();
            for span in l.spans {
                line.push_span(Span::styled(
                    span.content.into_owned(),
                    l.style.patch(span.style),
                ))
            }
            self.push(if first { Kind::Branch } else { Kind::Rail }, line);
            first = false;
        }
        self.message(start, raw, streaming);
    }
    pub fn end_response(&mut self) {
        self.flush();
        self.streaming = false;
    }
    pub fn flush(&mut self) {
        self.block.push_str(&std::mem::take(&mut self.partial));
        self.fence = None;
        if !self.block.trim().is_empty() {
            let block = std::mem::take(&mut self.block);
            self.render_markdown(&block, true)
        } else {
            self.block.clear()
        }
    }
    pub(super) fn delta(&mut self, d: &str) {
        for chunk in d.split_inclusive('\n') {
            self.partial.push_str(chunk);
            if !chunk.ends_with('\n') {
                continue;
            }
            let l = std::mem::take(&mut self.partial);
            self.block.push_str(&l);
            let t = l.trim();
            if let Some(mark) = t
                .chars()
                .next()
                .filter(|_| t.starts_with("```") || t.starts_with("~~~"))
            {
                if self.fence == Some(mark) {
                    self.flush()
                } else if self.fence.is_none() {
                    self.fence = Some(mark)
                }
            } else if self.fence.is_none() && t.is_empty() {
                self.flush()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flushes_complete_blocks_only() {
        let mut f = Feed::default();
        f.delta("**Hello");
        assert!(f.lines.is_empty());
        f.delta("**\n\n");
        let n = f.lines.len();
        assert!(n > 0);
        f.delta("```rs\nlet n = 1;\n\n");
        assert_eq!(f.lines.len(), n);
        f.delta("```\n");
        assert!(f.lines.len() > n);
    }

    #[test]
    fn terminal_sequences_are_not_executed() {
        let esc = char::from(27);
        let end = char::from(92);
        let text = format!(
            "a{esc}[2Jb{esc}]52;c;cGFzdGVk{esc}{end}c{esc}]8;;https://example.org{esc}{end}link{esc}]8;;{esc}{end}"
        );
        assert_eq!(clean(&text), "abclink");
        assert_eq!(clean("one\ntwo\tthree"), "one\ntwo\tthree");
        let mut f = Feed::default();
        f.line(&text);
        f.delta(&text[..2]);
        f.delta(&text[2..]);
        f.flush();
        assert!(f.lines.iter().all(|l| !l.line.to_string().contains(esc)));
    }
}
