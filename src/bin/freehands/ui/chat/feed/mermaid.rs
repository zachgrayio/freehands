//! Fenced diagrams share the chat grid in both frontends. Keep each diagram in
//! one logical row so a resize can change its height without moving message IDs.
use super::{Feed, Kind};
use mermaid_text::detect::{DiagramKind, detect};
use ratatui::prelude::*;
use std::cell::RefCell;
use tui_markdown::pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

pub(super) struct Diagram {
    pub source: String,
    pub first: bool,
    cache: RefCell<Option<(u16, Text<'static>)>>,
}

impl Diagram {
    pub fn text(&self, width: u16) -> Text<'static> {
        let mut cache = self.cache.borrow_mut();
        if let Some((cols, text)) = &*cache
            && *cols == width
        {
            return text.clone();
        }
        let options = mermaid_text::RenderOptions {
            max_width: Some(usize::from(width)),
            max_width_strict: true,
            ..Default::default()
        };
        // Never wrap box drawing across rows. Show the original code instead.
        let text = if width >= 8 {
            mermaid_text::render_with_options(&self.source, &options).ok()
        } else {
            None
        }
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| self.source.clone());
        let text = Text::raw(text);
        *cache = Some((width, text.clone()));
        text
    }
}

// Layout runs synchronously. Limit the work for model-supplied input and
// avoid formats such as packet and block with source-controlled canvas sizes.
fn supported(source: &str) -> bool {
    source.len() <= 4096
        && source.split(['\n', ';', '>', '&']).count() <= 128
        && matches!(
            detect(source),
            Ok(DiagramKind::Flowchart
                | DiagramKind::Sequence
                | DiagramKind::State
                | DiagramKind::Class
                | DiagramKind::Er
                | DiagramKind::Pie
                | DiagramKind::Mindmap)
        )
}

fn language(info: &str, name: &str) -> bool {
    info.split_whitespace()
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case(name))
}

impl Feed {
    pub(super) fn markdown_rows(&mut self, raw: &str, start: usize) {
        let images = self.images.enabled();
        // Match tui-markdown's extensions. Parse the whole block once so
        // reference links resolve across diagrams and other fences stay literal.
        let flags = Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_HEADING_ATTRIBUTES
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_SUPERSCRIPT
            | Options::ENABLE_SUBSCRIPT
            | Options::ENABLE_MATH
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_DEFINITION_LIST
            | Options::ENABLE_GFM
            | Options::ENABLE_TABLES;
        let raw = super::math::delimiters(raw, flags);
        let events = Parser::new_ext(&raw, flags);
        if !(images && raw.contains("![")) && !raw.contains("```") && !raw.contains("~~~") {
            self.markdown_events(events, start);
            return;
        }
        let mut pending = Vec::new();
        let mut previews = Vec::new();
        let mut depth = 0;
        let mut events = events.into_offset_iter();
        while let Some((event, range)) = events.next() {
            if depth == 0
                && let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = &event
                && (language(info, "mermaid")
                    || language(info, "math")
                    || language(info, "latex")
                    || (images && language(info, "svg")))
            {
                // CommonMark also emits End(CodeBlock) at EOF. Only replace a
                // real, closed fence, never an interrupted response.
                let mut source = String::new();
                let mut end = range.start;
                for (part, pos) in events.by_ref() {
                    if let Event::Text(text) = part {
                        source.push_str(&text);
                        end = pos.end;
                    } else {
                        break;
                    }
                }
                if end < range.end
                    && (language(info, "math") || language(info, "latex"))
                    && let Some(text) = super::math::render(&source)
                {
                    pending.extend([
                        Event::Start(Tag::Paragraph),
                        Event::Text(text.into()),
                        Event::End(TagEnd::Paragraph),
                    ]);
                } else if end < range.end
                    && language(info, "svg")
                    && let Some(preview) = self.images.svg(&source)
                {
                    self.markdown_events(pending.drain(..), start);
                    if self.document.is_none() {
                        self.push(Kind::Rail, "");
                    }
                    self.push(Kind::Image(Box::new(preview)), "");
                } else if end < range.end && language(info, "mermaid") && supported(&source) {
                    self.markdown_events(pending.drain(..), start);
                    let first = self.lines.len() == start;
                    if self.document.is_none() {
                        self.push(Kind::Rail, "");
                    }
                    self.push(
                        Kind::Diagram(Box::new(Diagram {
                            source,
                            first,
                            cache: RefCell::default(),
                        })),
                        "",
                    );
                } else {
                    pending.extend([
                        event,
                        Event::Text(source.into()),
                        Event::End(TagEnd::CodeBlock),
                    ]);
                }
                continue;
            }
            if depth >= 1
                && let Event::Start(Tag::Image { dest_url, .. }) = &event
                && let Some(image) = self.images.file(
                    dest_url,
                    Some(self.document.as_deref().unwrap_or(std::path::Path::new(""))),
                )
            {
                previews.push(image);
            }
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => (),
            }
            pending.push(event);
            // Keep the ordinary Markdown caption in the searchable text. Add
            // previews after its complete paragraph, not in the inline stream.
            if depth == 0 && !previews.is_empty() {
                self.markdown_events(pending.drain(..), start);
                for preview in previews.drain(..) {
                    self.push(Kind::Image(Box::new(preview)), "");
                }
            }
        }
        self.markdown_events(pending.into_iter(), start);
    }
}
