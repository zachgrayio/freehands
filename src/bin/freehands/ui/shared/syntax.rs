//! Display-only notebook cells. Token boundaries are byte offsets in the cleaned
//! source, so wrapping and palette changes do not need another syntax parse.
use super::markdown::color;
use super::{push_text, theme::Palette};
use ratatui::prelude::*;
use std::{path::Path, sync::LazyLock};
use syntect::{
    easy::HighlightLines,
    highlighting::ThemeSet,
    parsing::{SyntaxReference, SyntaxSet},
};

static SYNTAX: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEMES: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

pub(in crate::ui) struct Cell {
    pub text: String,
    // End offset and theme-independent token color.
    tokens: Vec<(usize, Color)>,
}

fn syntax_for_token(token: &str) -> Option<&'static SyntaxReference> {
    if let Some(syntax) = SYNTAX.find_syntax_by_extension(token) {
        return Some(syntax);
    }
    let lower = token.to_ascii_lowercase();
    if let Some(syntax) = SYNTAX.find_syntax_by_extension(&lower) {
        return Some(syntax);
    }
    let alias = match lower.as_str() {
        "bzl" | "bazel" | "star" | "build" | "workspace" => "py",
        "bb" | "cljs" | "cljc" | "edn" => "clj",
        "mjs" | "cjs" => "js",
        "mts" | "cts" => "ts",
        "jsonl" | "ndjson" | "jsonc" => "json",
        "mdx" => "md",
        _ => return None,
    };
    SYNTAX.find_syntax_by_extension(alias)
}

pub(in crate::ui) fn extension(mode: freehands::shell::ToolMode) -> &'static str {
    &mode.editor().extension
}
impl Cell {
    pub fn notebook(source: &str, mode: freehands::shell::ToolMode) -> Self {
        Self::syntax(source.to_owned(), extension(mode))
    }
    pub fn for_path(text: String, path: &Path) -> Self {
        let syntax = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(syntax_for_token)
            .or_else(|| {
                path.extension()
                    .and_then(|s| s.to_str())
                    .and_then(syntax_for_token)
            })
            .or_else(|| {
                text.lines()
                    .next()
                    .and_then(|line| SYNTAX.find_syntax_by_first_line(line))
            })
            .unwrap_or_else(|| SYNTAX.find_syntax_plain_text());
        Self::highlight(text, syntax)
    }
    pub fn syntax(text: String, extension: &str) -> Self {
        let syntax = syntax_for_token(extension).unwrap_or_else(|| SYNTAX.find_syntax_plain_text());
        Self::highlight(text, syntax)
    }
    fn highlight(text: String, syntax: &'static SyntaxReference) -> Self {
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
        self.lines_with(|c| color(c, p))
    }
    /// Feed rows bind the palette at paint time, including after a theme change.
    pub fn source_lines(&self) -> Vec<Line<'static>> {
        self.lines_with(std::convert::identity)
    }
    fn lines_with(&self, ink: impl Fn(Color) -> Color + Copy) -> Vec<Line<'static>> {
        let mut start = 0;
        self.text
            .split('\n')
            .map(|s| {
                let mut line = Line::default();
                self.draw_with(&mut line, start, s.len(), ink);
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
    pub fn draw<'a>(&'a self, line: &mut Line<'a>, start: usize, len: usize, p: Palette) {
        self.draw_with(line, start, len, |c| color(c, p));
    }
    fn draw_with<'a>(
        &'a self,
        line: &mut Line<'a>,
        mut start: usize,
        len: usize,
        ink: impl Fn(Color) -> Color,
    ) {
        let end = start + len;
        let first = self.tokens.partition_point(|&(at, _)| at <= start);
        for &(at, c) in &self.tokens[first..] {
            let next = at.min(end);
            push_text(line, &self.text[start..next], ink(c));
            start = next;
            if start == end {
                return;
            }
        }
        push_text(line, &self.text[start..end], ink(Color::Reset));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn distinct_colors(cell: &Cell) -> usize {
        let mut colors = Vec::new();
        for &(_, c) in &cell.tokens {
            if !colors.contains(&c) {
                colors.push(c);
            }
        }
        colors.len()
    }

    #[test]
    fn common_modern_languages_and_special_filenames_are_highlighted() {
        let cases = [
            ("Cargo.toml", "[package]\nname = \"freehands\"\n"),
            ("src/app.ts", "export interface User { id: number; }\n"),
            (
                "src/App.tsx",
                "export const App = () => <div className=\"x\" />;\n",
            ),
            (
                "BUILD.bazel",
                "rust_binary(name = \"app\", srcs = [\"main.rs\"])\n",
            ),
            ("rules.bzl", "def build(name):\n    return name\n"),
            ("Dockerfile", "FROM debian:bookworm\nRUN echo ok\n"),
            ("Makefile", "all:\n\t@echo ok\n"),
            ("main.zig", "pub fn main() void { const x: u32 = 1; }\n"),
            (
                "deploy.ps1",
                "function Run { param($x) Write-Host \"hi\" }\n",
            ),
            (
                "api.proto",
                "syntax = \"proto3\";\nmessage Req { string id = 1; }\n",
            ),
            (
                "flake.nix",
                "{ inputs, ... }: { description = \"test\"; }\n",
            ),
            (
                "main.tf",
                "resource \"aws_s3_bucket\" \"b\" { bucket = \"x\" }\n",
            ),
            ("app.cljs", "(defn greet [x] (str \"hi \" x))\n"),
            (
                "script",
                "#!/usr/bin/env python3\ndef answer():\n    return 42\n",
            ),
        ];
        for (path, source) in cases {
            let cell = Cell::for_path(source.to_owned(), Path::new(path));
            assert!(
                distinct_colors(&cell) > 1,
                "expected syntax highlighting for {path}"
            );
        }
    }
}
