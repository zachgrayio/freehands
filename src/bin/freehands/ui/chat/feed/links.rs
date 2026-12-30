//! Keep link targets in the feed, not in terminal escape sequences. Both
//! hosts receive the same styled text and use the same click coordinates.
use super::{Feed, FlatMarkdown};
use crate::ui::chat::prompt::Files;
use ratatui::prelude::*;
use std::{collections::HashMap, sync::atomic::Ordering};
use tui_markdown::pulldown_cmark::{Event, Parser, Tag, TagEnd};

// The upper half of the mask is reserved for the current workspace scan.
// Unlike explicit destinations, these links are resolved at paint time.
const FILE: usize = 1 << 23;

#[derive(Default)]
pub(super) struct Links {
    urls: Vec<String>,
    index: HashMap<String, u32>,
}

impl Links {
    // Background RGB is unused in the feed's unthemed, underlined spans.
    // Store a one-based ID there; Row::view removes it before painting.
    fn add(&mut self, url: &str) -> u32 {
        if url.is_empty() || url.chars().any(char::is_control) {
            return 0;
        }
        if let Some(&id) = self.index.get(url) {
            return id;
        }
        if self.urls.len() >= FILE - 1 {
            return 0;
        }
        let owned = url.to_owned();
        self.urls.push(owned.clone());
        let id = self.urls.len() as u32;
        self.index.insert(owned, id);
        id
    }

    pub fn get<'a>(&'a self, color: Color, files: Option<&'a Files>) -> Option<&'a str> {
        let Color::Rgb(r, g, b) = color else {
            return None;
        };
        let id = u32::from_be_bytes([0, r, g, b]) as usize;
        if id >= FILE {
            return files?.path(id - FILE);
        }
        self.urls.get(id.checked_sub(1)?).map(String::as_str)
    }

    // Preserve the original text in user bubbles, including Markdown syntax.
    pub fn literal(&mut self, text: &str) -> Line<'static> {
        if !text.contains('[') {
            return Line::from(text.to_owned());
        }
        let mut line = Line::default();
        let mut from = 0;
        for (event, range) in Parser::new(text).into_offset_iter() {
            if let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event
                && range.start >= from
            {
                let id = self.add(&dest_url);
                if id == 0 {
                    continue;
                }
                if range.start > from {
                    line.push_span(text[from..range.start].to_owned());
                }
                from = range.end;
                line.push_span(
                    text[range]
                        .to_owned()
                        .blue()
                        .underlined()
                        .bg(Color::from_u32(id)),
                );
            }
        }
        if from < text.len() {
            line.push_span(text[from..].to_owned());
        }
        line
    }

    // Bare URLs also occur in user messages and status lines. Never turn a
    // URL-looking part of an explicit label into a different destination.
    pub fn detect(&mut self, line: &mut Line<'static>) {
        if !line.spans.iter().any(|s| s.content.contains("://")) {
            return;
        }
        for span in std::mem::take(&mut line.spans) {
            if span.style.bg.is_some() || !span.content.contains("://") {
                line.push_span(span);
                continue;
            }
            let text = span.content.as_ref();
            let mut from = 0;
            for (colon, _) in text.match_indices("://") {
                if colon < from {
                    continue;
                }
                let scheme = text[from..colon]
                    .rsplit(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .next()
                    .unwrap_or_default();
                if !web_scheme(scheme) {
                    continue;
                }
                let start = colon - scheme.len();
                let url = bare_url(&text[start..]);
                if url.len() <= colon + 3 - start {
                    continue;
                }
                let id = self.add(url);
                if id == 0 {
                    continue;
                }
                if start > from {
                    line.push_span(Span::styled(text[from..start].to_owned(), span.style));
                }
                line.push_span(Span::styled(
                    url.to_owned(),
                    span.style.blue().underlined().bg(Color::from_u32(id)),
                ));
                from = start + url.len();
            }
            if from == 0 {
                line.push_span(span);
            } else if from < text.len() {
                line.push_span(Span::styled(text[from..].to_owned(), span.style));
            }
        }
    }
}

pub(super) fn web_scheme(scheme: &str) -> bool {
    scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
}

fn bare_url(text: &str) -> &str {
    let mut depth = 0;
    let end = text
        .find(|ch: char| match ch {
            '(' => {
                depth += 1;
                false
            }
            ')' if depth > 0 => {
                depth -= 1;
                false
            }
            ')' | '<' | '>' | '"' | '`' => true,
            _ => ch.is_whitespace() || ch.is_control(),
        })
        .unwrap_or(text.len());
    text[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', ']', '}'])
}

impl Feed {
    pub(super) fn markdown_events<'a>(
        &mut self,
        events: impl Iterator<Item = Event<'a>>,
        start: usize,
    ) {
        let styles = FlatMarkdown::default();
        let current = styles.link_id.clone();
        let mut stack = Vec::new();
        let events = events.map(super::math::event).inspect(|event| {
            // tui-markdown asks for the link style on both the opening tag
            // (label) and the closing tag (printed destination). Restore the
            // enclosing link (or 0) as soon as the next event arrives.
            let id = match event {
                Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                    let id = self.links.add(dest_url);
                    stack.push(id);
                    id
                }
                Event::End(TagEnd::Link | TagEnd::Image) => stack.pop().unwrap_or_default(),
                _ => stack.last().copied().unwrap_or_default(),
            };
            current.store(id, Ordering::Relaxed);
        });
        let text = tui_markdown::Options::new(styles).render_events(events);
        self.markdown_lines(text, start);
    }
}

// Keep matching out of measurement and cache hits. Splitting spans changes
// only the style, never the text that Paragraph wraps or selection copies.
pub(super) fn project_links<'a>(
    line: &mut Line<'a>,
    text: &'a str,
    style: Style,
    files: &Files,
    ink: Color,
    mask: bool,
) {
    let marked = |id: usize| {
        let link = style.fg(ink).underlined();
        if mask {
            link.bg(Color::from_u32((FILE + id) as u32))
        } else {
            link
        }
    };
    // Inline code often contains a single path with spaces or punctuation.
    if let Some(id) = files.find_exact(text) {
        line.push_span(Span::styled(text, marked(id)));
        return;
    }
    let mut from = 0;
    let mut cursor = 0;
    let delimiter = |c: char| c.is_whitespace() || r#""'`()[]{}<>,;=|"#.contains(c);
    while cursor < text.len() {
        let rest = &text[cursor..];
        let at_boundary = cursor == 0 || text[..cursor].chars().next_back().is_none_or(delimiter);
        if at_boundary
            && let Some(quote @ ('"' | '\'' | '`')) = rest.chars().next()
            && let Some((quoted, _)) = rest[1..].split_once(quote)
            && let Some(id) = files.find_exact(quoted)
        {
            line.push_span(Span::styled(&text[from..cursor + 1], style));
            line.push_span(Span::styled(quoted, marked(id)));
            from = cursor + 1 + quoted.len();
            cursor = from + 1;
            continue;
        }
        if let Some(c) = rest.chars().next()
            && delimiter(c)
        {
            cursor += c.len_utf8();
            continue;
        }
        let token = rest.split(delimiter).next().unwrap_or_default();
        let start = cursor;
        cursor += token.len();
        let explicit = token.starts_with('@');
        let path = file_token(token);
        if !path.is_empty()
            && (explicit || path.contains(['/', '\\', '.']))
            && let Some(id) = files.find(path, explicit)
        {
            let begin = start + usize::from(explicit);
            if begin > from {
                line.push_span(Span::styled(&text[from..begin], style));
            }
            line.push_span(Span::styled(path, marked(id)));
            from = begin + path.len();
        }
    }
    if from < text.len() {
        line.push_span(Span::styled(&text[from..], style));
    }
}

fn file_token(token: &str) -> &str {
    let mut path = token
        .strip_prefix('@')
        .unwrap_or(token)
        .trim_end_matches(['.', ':', '!', '?']);
    // A compiler location can end in :line or :line:column.
    for _ in 0..2 {
        if let Some((prefix, number)) = path.rsplit_once(':')
            && number.parse::<usize>().is_ok()
        {
            path = prefix;
        }
    }
    if let Some((prefix, location)) = path.rsplit_once("#L")
        && location.parse::<usize>().is_ok()
    {
        path = prefix;
    }
    path
}
