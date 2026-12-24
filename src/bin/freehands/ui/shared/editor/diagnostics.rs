//! Local editing only. The debounced parser never shares a process with a notebook.
use crate::ui::shared::{
    syntax::{Cell as Syntax, extension},
    theme::Palette,
};
use freehands::shell::ToolMode;
use freehands_code_mode::Diagnostic;
use ratatui::prelude::{Buffer, Modifier, Rect};
use ratatui_textarea::TextArea;
use std::time::Duration;
use tokio::task::JoinSet;

const MAX_DRAFT: usize = 32 * 1024;
#[derive(Default)]
pub(in crate::ui) struct Draft {
    syntax: Option<Syntax>,
    mode: Option<ToolMode>,
    checks: JoinSet<Option<Vec<Diagnostic>>>,
    pub status: Status,
    errors: Vec<Diagnostic>,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Status {
    #[default]
    Unchecked,
    Checking,
    Valid,
    Invalid,
    Unavailable,
}
impl Draft {
    pub fn update(&mut self, source: &str, mode: ToolMode) {
        if source.is_empty() || source.len() > MAX_DRAFT {
            *self = Self::default();
            if source.len() > MAX_DRAFT && mode.capabilities().diagnostics {
                self.status = Status::Unavailable;
            }
            return;
        }
        if self.mode == Some(mode) && self.syntax.as_ref().is_some_and(|s| s.text == source) {
            return;
        }
        self.checks = JoinSet::new();
        self.status = Status::Unchecked;
        self.errors.clear();
        self.mode = Some(mode);
        self.syntax = Some(Syntax::syntax(source.to_owned(), extension(mode)));
        if mode.capabilities().diagnostics
            && !source.trim().is_empty()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            self.status = Status::Checking;
            let draft = source.to_owned();
            self.checks.spawn(async move {
                tokio::time::sleep(Duration::from_millis(350)).await;
                tokio::time::timeout(
                    Duration::from_secs(3),
                    freehands::shell::check_draft(mode, &draft),
                )
                .await
                .ok()
                .and_then(Result::ok)
            });
        }
    }
    pub fn poll_ready(&mut self, cx: &mut std::task::Context<'_>) -> bool {
        if let std::task::Poll::Ready(Some(result)) = self.checks.poll_join_next(cx) {
            if let Ok(Some(errors)) = result {
                self.status = if errors.is_empty() {
                    Status::Valid
                } else {
                    Status::Invalid
                };
                self.errors = errors;
            } else {
                self.status = Status::Unavailable;
            }
            true
        } else {
            false
        }
    }
    pub fn message(&self) -> Option<&str> {
        if self.status == Status::Unavailable {
            Some("Draft check unavailable")
        } else {
            self.errors.first().map(|e| e.message.as_str())
        }
    }
    pub fn paint(&self, field: &TextArea<'_>, area: Rect, buf: &mut Buffer, p: Palette) {
        let Some(syntax) = &self.syntax else { return };
        let marked: Vec<_> = self
            .errors
            .iter()
            .map(|&Diagnostic { start, end, .. }| {
                if start < end {
                    return start..end;
                }
                // At EOF underline the last non-space character, not a blank cursor.
                let at = syntax
                    .text
                    .get(..start)
                    .unwrap_or(&syntax.text)
                    .trim_end()
                    .char_indices()
                    .next_back()
                    .map_or(0, |(i, _)| i);
                at..at + 1
            })
            .collect();
        let (top, left) = field.scroll_offset();
        let mut offsets = Vec::new();
        let mut start = 0;
        for line in field.lines() {
            offsets.push(start);
            start += line.len() + 1;
        }
        // Ask the editor where each visible row begins so wrapping, tabs and
        // scrolling use exactly the same map as keyboard movement.
        for y in area.y..area.bottom() {
            let row = usize::from(top) + usize::from(y - area.y);
            let first = field.screen_to_data(row, left.into());
            let line = &field.lines()[first.0];
            let bytes: Vec<_> = line
                .char_indices()
                .map(|(i, _)| offsets[first.0] + i)
                .chain([offsets[first.0] + line.len()])
                .collect();
            for x in area.x..area.right() {
                let cell = &mut buf[(x, y)];
                if cell.symbol().trim().is_empty() {
                    continue;
                }
                let pos = field.screen_to_data(row, usize::from(left) + usize::from(x - area.x));
                if pos.0 != first.0 {
                    continue;
                }
                let Some(&at) = bytes.get(pos.1) else {
                    continue;
                };
                let marked = marked.iter().any(|range| range.contains(&at));
                if marked {
                    cell.modifier.insert(Modifier::UNDERLINED);
                }
                if cell.bg != p.accent {
                    cell.set_fg(if marked {
                        p.error
                    } else {
                        syntax.foreground(at, p)
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::shared::editor::accept;
    use freehands::shell::NotebookState;
    use ratatui::prelude::Widget;
    #[test]
    fn completes_runtime_identifiers_and_marks_syntax_without_editing_source() {
        let mut field = TextArea::default();
        field.insert_str("let x = unique_b");
        let mut state = NotebookState::default();
        state
            .bindings
            .push(("Values".into(), "unique_binding".into(), "int".into()));
        assert!(accept(
            &mut field,
            &state,
            "ocaml".parse::<ToolMode>().expect("provider ID")
        ));
        assert_eq!(field.lines(), &["let x = unique_binding"]);
        let mut draft = Draft::default();
        draft.update(
            &field.lines()[0],
            "ocaml".parse::<ToolMode>().expect("provider ID"),
        );
        draft.errors.push(Diagnostic {
            start: 8,
            end: 14,
            message: "test".into(),
        });
        let p = crate::ui::shared::theme::Theme::Light.palette();
        let area = Rect::new(0, 0, 40, 1);
        let mut buf = Buffer::empty(area);
        (&field).render(area, &mut buf);
        draft.paint(&field, area, &mut buf, p);
        assert!(buf[(8, 0)].modifier.contains(Modifier::UNDERLINED));
        assert_eq!(buf[(8, 0)].fg, p.error);
        assert_ne!(buf[(0, 0)].fg, buf[(4, 0)].fg);
        draft.update(
            "let x = 1;;",
            "ocaml".parse::<ToolMode>().expect("provider ID"),
        );
        assert!(draft.message().is_none());
    }
}
