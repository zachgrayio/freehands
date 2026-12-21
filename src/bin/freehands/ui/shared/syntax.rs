//! Display-only notebook cells. Token boundaries are byte offsets in the cleaned
//! source, so wrapping and palette changes do not need another syntax parse.
use super::markdown::color;
use super::{push_text, theme::Palette};
use ratatui::prelude::*;
use std::sync::LazyLock;
use syntect::{easy::HighlightLines, highlighting::ThemeSet, parsing::SyntaxSet};

static SYNTAX: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);
static THEMES: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

pub(in crate::ui) struct Cell {
    pub text: String,
    // End offset and theme-independent token color.
    tokens: Vec<(usize, Color)>,
}

pub(in crate::ui) fn extension(mode: freehands::shell::ToolMode) -> &'static str {
    &mode.editor().extension
}
impl Cell {
    pub fn notebook(source: &str, mode: freehands::shell::ToolMode) -> Self {
        Self::syntax(source.to_owned(), extension(mode))
    }
    pub fn syntax(text: String, extension: &str) -> Self {
        let syntax = SYNTAX
            .find_syntax_by_extension(extension)
            .unwrap_or_else(|| SYNTAX.find_syntax_plain_text());
        let mut lexer = HighlightLines::new(syntax, &THEMES.themes["base16-ocean.dark"]);
        let mut tokens = Vec::new();
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            // Don't run regexes over arbitrary amounts of embedded file data.
            if line.len() > 16_384 || offset > 128 * 1024 {
                break;
            }
            let Ok(parts) = lexer.highlight_line(line, &SYNTAX) else {
                break;
            };
            for (style, part) in parts {
                let c = style.foreground;
                offset += part.len();
                tokens.push((offset, Color::Rgb(c.r, c.g, c.b)));
            }
        }
        Self { text, tokens }
    }

    pub fn foreground(&self, byte: usize, p: Palette) -> Color {
        let i = self.tokens.partition_point(|&(end, _)| end <= byte);
        self.tokens.get(i).map_or(p.text, |&(_, c)| color(c, p))
    }
    pub fn lines(&self, p: Palette) -> Vec<Line<'static>> {
        let mut start = 0;
        self.text
            .split('\n')
            .map(|s| {
                let mut line = Line::default();
                self.draw(&mut line, start, s.len(), p);
                start += s.len() + 1;
                Line::from(
                    line.spans
                        .into_iter()
                        .map(|span| Span::styled(span.content.into_owned(), span.style))
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    }
    pub fn draw<'a>(&'a self, line: &mut Line<'a>, mut start: usize, len: usize, p: Palette) {
        let end = start + len;
        let first = self.tokens.partition_point(|&(at, _)| at <= start);
        for &(at, c) in &self.tokens[first..] {
            let next = at.min(end);
            push_text(line, &self.text[start..next], color(c, p));
            start = next;
            if start == end {
                return;
            }
        }
        push_text(line, &self.text[start..end], p.text);
    }
}
