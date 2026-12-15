use super::{prompt::Slash, theme::Palette};
use clap::ValueEnum;
use freehand::agent::Event;
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};
use std::time::Instant;

// Parse complete blocks, not individual deltas: an escape can span frames.
fn clean(raw: &str) -> String {
    struct Plain(String);
    impl vte::Perform for Plain {
        fn print(&mut self, ch: char) {
            self.0.push(ch)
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
impl Row {
    fn view(&self, p: Palette, width: u16) -> (Line<'static>, Paragraph<'static>) {
        let mut text = self.line.clone();
        for span in &mut text.spans {
            span.style.fg = span.style.fg.map(|c| match c {
                Color::Cyan => p.code,
                Color::Blue => p.accent,
                Color::DarkGray => p.muted,
                Color::Green => p.good,
                Color::Red => p.error,
                _ => p.text,
            });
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

pub enum Scroll {
    Lines(isize),
    PageUp,
    PageDown,
    First,
    Latest,
}

/// Positions are screen rows, not logical lines. `None` follows new output.
#[derive(Default)]
struct Viewport {
    top: Option<usize>,
    width: u16,
    height: usize,
    // Cumulative wrapped row ends. The feed is append-only between resets.
    ends: Vec<usize>,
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

#[derive(Default)]
pub struct Feed {
    lines: Vec<Row>,
    viewport: Viewport,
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
        if self.lines.last().is_some_and(|row| row.line.width() > 0) {
            self.push(Kind::Body, "")
        }
    }
    pub fn banner(&mut self, route: &str, path: &str, trusted: bool) {
        self.push(
            Kind::Heading,
            Line::from(vec![
                "Freehand  ".bold(),
                concat!("v", env!("CARGO_PKG_VERSION"))
                    .dark_gray()
                    .not_bold(),
            ]),
        );
        self.push(Kind::Muted, route.to_string());
        self.push(Kind::Muted, clean(path));
        if !trusted {
            self.push(
                Kind::Body,
                "Untrusted folder · skipped project instructions".dark_gray(),
            )
        }
    }
    pub fn user(&mut self, text: &str) {
        self.viewport.top = None;
        self.gap();
        for (i, l) in clean(text).lines().enumerate() {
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
        self.user(text);
        self.gap();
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
    pub fn tool(&mut self, text: &str) {
        self.push(Kind::Rail, "");
        self.push(Kind::Branch, clean(text).dark_gray());
    }
    pub fn markdown(&mut self, s: &str) {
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
    }
    pub fn flush(&mut self) {
        self.block.push_str(&std::mem::take(&mut self.partial));
        self.fence = None;
        if !self.block.trim().is_empty() {
            let block = std::mem::take(&mut self.block);
            self.markdown(&block)
        } else {
            self.block.clear()
        }
    }
    fn delta(&mut self, d: &str) {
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
            f.render_widget(
                body.scroll((cut as u16, 0)),
                Rect::new(area.x + indent, y, area.width - indent, height),
            );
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

impl super::Ui {
    pub fn event(&mut self, e: Event) {
        match e {
            Event::Usage { context, cost } => self.usage(context, cost),
            Event::Waiting => {
                self.feed.waiting = Some(Instant::now());
                self.feed.phase = "Thinking".into()
            }
            Event::Thinking(t) => {
                self.feed.waiting = None;
                if self.feed.thinking {
                    self.feed.phase = clean(&t).chars().take(100).collect()
                }
            }
            Event::Text(t) | Event::UnstreamedText(t) => {
                self.feed.waiting = None;
                self.feed.bytes += t.len();
                self.feed.phase = "Writing".into();
                self.feed.delta(&t)
            }
            Event::Tool(t) => {
                self.feed.flush();
                self.feed.phase = clean(&t);
                self.feed.waiting = None
            }
            Event::Line(t) | Event::Retry(t) => {
                self.feed.flush();
                self.feed.tool(&t)
            }
        }
    }
}
