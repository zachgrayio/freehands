//! Format inspector records and lazily cache highlighted spans.
use super::{Link, Palette, Row, Syntax, clean, transcript};
use ratatui::prelude::*;

impl Row {
    pub(super) fn new(label: impl AsRef<str>, body: String) -> Self {
        Self {
            label: clean(label.as_ref()).replace(['\n', '\t'], " "),
            // Retain the owned allocation for plain records; parse terminal
            // control sequences only when the input can contain them.
            body: if body
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            {
                clean(&body)
            } else {
                body
            },
            code: None,
            raw: None,
            raw_syntax: Default::default(),
            syntax: Default::default(),
            key: String::new(),
            link: Link::None,
            live: false,
        }
    }
    pub(super) fn code(mut self, source: &str, ext: &'static str) -> Self {
        let source = clean(source);
        if !source.is_empty()
            && let Some((start, _)) = self.body.match_indices(&source).find(|(start, _)| {
                (*start == 0 || self.body[..*start].ends_with('\n')) && {
                    let tail = &self.body[*start + source.len()..];
                    tail.is_empty() || tail.starts_with('\n')
                }
            })
        {
            self.code = Some((start..start + source.len(), ext));
        }
        self
    }
    pub(super) fn json(label: String, body: String) -> Self {
        let mut row = Self::new(label, body);
        row.code = Some((0..row.body.len(), "json"));
        row
    }
    pub(super) fn record(&mut self, value: &serde_json::Value) {
        let raw = transcript::pretty(value);
        if self.body.trim().is_empty() {
            self.body = raw;
            self.code = Some((0..self.body.len(), "json"));
        } else {
            self.raw = Some(raw);
        }
    }
    pub(super) fn lines(&self, p: Palette, raw: bool) -> Vec<Line<'_>> {
        if raw && let Some(json) = &self.raw {
            return self
                .raw_syntax
                .get_or_init(|| Box::new(Syntax::syntax(json.clone(), "json")))
                .lines(p);
        }
        if let Some((range, ext)) = &self.code {
            let syntax = self.syntax.get_or_init(|| {
                let s = &self.body[range.clone()];
                Box::new(if *ext == "ml" {
                    Syntax::new(s)
                } else {
                    Syntax::syntax(s.into(), ext)
                })
            });
            let mut lines: Vec<_> = self.body[..range.start].lines().map(Line::raw).collect();
            lines.extend(syntax.lines(p));
            let rest = &self.body[range.end..];
            lines.extend(
                rest.strip_prefix('\n')
                    .unwrap_or(rest)
                    .lines()
                    .map(Line::raw),
            );
            return lines;
        }
        if !matches!(self.link, Link::Turn(_)) && self.body.contains("```") {
            return crate::ui::shared::markdown::outbox(&self.body, p).lines;
        }
        self.body
            .lines()
            .map(|s| match s.chars().next() {
                Some('+') if matches!(self.link, Link::Turn(_)) => Line::raw(s).fg(p.good),
                Some('-') if matches!(self.link, Link::Turn(_)) => Line::raw(s).fg(p.error),
                _ => Line::raw(s),
            })
            .collect()
    }
}
