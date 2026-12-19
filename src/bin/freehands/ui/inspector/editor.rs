//! Local editing only. The debounced parser never shares a process with a notebook.
use super::{Buffer, JoinSet, Modifier, Palette, Rect, Syntax, TextArea};
use freehands::shell::NotebookState;
use std::{process::Stdio, time::Duration};
use tokio::io::AsyncWriteExt;

const MAX_DRAFT: usize = 32 * 1024;
type Diagnostic = (usize, usize, String);
#[derive(Default)]
pub(super) struct Draft {
    syntax: Option<Syntax>,
    checks: JoinSet<Option<Diagnostic>>,
    error: Option<Diagnostic>,
}
async fn check(source: String) -> Option<Diagnostic> {
    tokio::time::sleep(Duration::from_millis(350)).await;
    let mut cmd = tokio::process::Command::new(std::env::current_exe().ok()?);
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut child = cmd
        .arg("--internal-ocaml")
        .env("FREEHANDS_PARSE_DRAFT", "1")
        .env_remove("OPENAI_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut request = serde_json::to_vec(&source).ok()?;
    request.push(b'\n');
    child.stdin.take()?.write_all(&request).await.ok()?;
    let result = child.wait_with_output().await.ok()?;
    serde_json::from_slice(&result.stdout).ok()
}
impl Draft {
    pub fn update(&mut self, source: &str) {
        if source.is_empty() || source.len() > MAX_DRAFT {
            if self.syntax.is_some() {
                *self = Self::default();
            }
            return;
        }
        if self.syntax.as_ref().is_some_and(|s| s.text == source) {
            return;
        }
        self.checks = JoinSet::new();
        self.error = None;
        self.syntax = Some(Syntax::syntax(source.to_owned(), "ml"));
        if !cfg!(test) && !source.trim().is_empty() {
            let draft = source.to_owned();
            self.checks.spawn(async move {
                tokio::time::timeout(Duration::from_secs(3), check(draft))
                    .await
                    .ok()
                    .flatten()
            });
        }
    }
    pub async fn ready(&mut self) {
        if let Some(result) = self.checks.join_next().await {
            self.error = result.ok().flatten();
        } else {
            std::future::pending().await
        }
    }
    pub fn message(&self) -> Option<&str> {
        self.error.as_ref().map(|e| e.2.as_str())
    }
    pub fn paint(&self, field: &TextArea<'_>, area: Rect, buf: &mut Buffer, p: Palette) {
        let Some(syntax) = &self.syntax else { return };
        let marked = self.error.as_ref().map(|&(start, end, _)| {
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
        });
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
                let marked = marked.as_ref().is_some_and(|range| range.contains(&at));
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

const WORDS: &str = "let rec in and fun function match with try raise if then else begin end type module struct sig open include true false None Some Ok Error print_endline print_int string_of_int int_of_string failwith read read_lines write run capture cmd load_library library_path Base Json Sexp Sh List.map List.iter List.filter List.fold_left List.rev List.length List.find_opt List.concat_map String.split_on_char String.concat String.length String.trim Printf.printf Printf.sprintf Json.from_string Json.to_string Json.Util.member Base.String.split_lines";

fn prefix<'a>(field: &'a TextArea<'_>) -> &'a str {
    let cursor = field.cursor();
    let line = &field.lines()[cursor.0];
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '\'' | '.');
    let next = line.char_indices().nth(cursor.1);
    if field.is_selecting() || next.is_some_and(|(_, c)| word(c)) {
        return "";
    }
    line[..next.map_or(line.len(), |(i, _)| i)]
        .rsplit(|c| !word(c))
        .next()
        .unwrap_or_default()
}
pub(super) fn suggestions(field: &TextArea<'_>, state: &NotebookState) -> Vec<String> {
    let prefix = prefix(field);
    if prefix.is_empty() {
        return vec![];
    }
    let mut choices: Vec<_> = state
        .bindings
        .iter()
        .map(|(_, name, _)| name.as_str())
        .chain(WORDS.split_whitespace())
        .filter(|name| name.starts_with(prefix) && *name != prefix)
        .map(str::to_owned)
        .collect();
    choices.sort();
    choices.dedup();
    choices
}

pub(super) fn accept(field: &mut TextArea<'_>, state: &NotebookState) -> bool {
    let choices = suggestions(field, state);
    let Some(choice) = choices.first() else {
        return false;
    };
    field.insert_str(&choice[prefix(field).len()..]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::prelude::Widget;
    #[test]
    fn completes_runtime_identifiers_and_marks_syntax_without_editing_source() {
        let mut field = TextArea::default();
        field.insert_str("let x = unique_b");
        let mut state = NotebookState::default();
        state
            .bindings
            .push(("Values".into(), "unique_binding".into(), "int".into()));
        assert!(accept(&mut field, &state));
        assert_eq!(field.lines(), &["let x = unique_binding"]);
        let mut draft = Draft::default();
        draft.update(&field.lines()[0]);
        draft.error = Some((8, 14, "test".into()));
        let p = crate::ui::shared::theme::Theme::Light.palette();
        let area = Rect::new(0, 0, 40, 1);
        let mut buf = Buffer::empty(area);
        (&field).render(area, &mut buf);
        draft.paint(&field, area, &mut buf, p);
        assert!(buf[(8, 0)].modifier.contains(Modifier::UNDERLINED));
        assert_eq!(buf[(8, 0)].fg, p.error);
        assert_ne!(buf[(0, 0)].fg, buf[(4, 0)].fg);
        draft.update("let x = 1;;");
        assert!(draft.message().is_none());
    }
}
