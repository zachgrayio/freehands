//! The live worksheet is a read-only projection of the interpreter plus a
//! separate composer. Inspection and saved previews are never live bindings.
mod panes;
mod render;
mod table;
mod tabs;
pub(super) use tabs::Languages;
pub(in crate::ui) use tabs::{Archive, Drafts, Runtimes};

use super::{Arc, Command, Inspector, Intent, Syntax, clean};
use crate::ui::shared::{editor, grid};
use crossterm::event::{Event, KeyCode as Key, KeyModifiers, MouseButton, MouseEventKind as Mouse};
use freehands::shell::{NotebookCell, NotebookView};
use ratatui::layout::{Position, Rect};
use std::{collections::HashSet, sync::Weak};
use tokio::task::JoinHandle;

pub(super) struct GridUpdate {
    index: usize,
    // Identity only: parked pages must not pin a popped cell's SQL cache.
    cell: Weak<NotebookCell>,
    page: grid::Page,
    rows: Vec<Vec<Option<String>>>,
    notice: String,
}

#[derive(Default)]
pub(super) struct Book {
    pub(super) history: bool,
    pub(super) history_button: Rect,
    pub(super) runtime: NotebookView,
    pub(super) draft: editor::Draft,
    hide_env: bool,
    filter: String,
    filtering: bool,
    filter_box: Rect,
    env_button: Rect,
    pub(super) env: Rect,
    pub(super) editor: Rect,
    env_scroll: u16,
    pop: Rect,
    confirm_pop: bool,
    pages: std::collections::HashMap<usize, GridUpdate>,
    job: Option<JoinHandle<anyhow::Result<GridUpdate>>>,
    controls: Vec<(Rect, usize, grid::Action)>,
    headers: Vec<(u16, usize)>,
    visible_code: std::collections::HashMap<usize, (Weak<NotebookCell>, Syntax)>,
    folded: HashSet<usize>,
    last: usize,
    last_inspection: usize,
    pub(super) offset: usize,
    limit: usize,
}

impl Book {
    // Poll in place: a tab switch or a losing select! branch must not drop a job.
    fn poll_ready(&mut self, cx: &mut std::task::Context<'_>, notice: &mut String) -> bool {
        if self.draft.poll_ready(cx) {
            return true;
        }
        let Some(job) = &mut self.job else {
            return false;
        };
        let std::task::Poll::Ready(result) = std::pin::Pin::new(job).poll(cx) else {
            return false;
        };
        self.job = None;
        match result.map_err(anyhow::Error::from).and_then(|r| r) {
            Ok(update) if !update.notice.is_empty() => *notice = update.notice,
            Ok(update) => {
                if self
                    .runtime
                    .shared_snapshot()
                    .cells
                    .get(update.index)
                    .is_some_and(|cell| Arc::as_ptr(cell) == update.cell.as_ptr())
                {
                    self.pages.insert(update.index, update);
                }
                if notice == "Reading result…" {
                    notice.clear();
                }
            }
            Err(e) => *notice = format!("Table: {e}"),
        }
        true
    }
}

impl Inspector {
    pub fn attach(&mut self, runtime: NotebookView) {
        if !self.book.runtime.same_runtime(&runtime) {
            // A desktop refresh often reattaches the same view. Only a different
            // view invalidates cell references, diagnostics and the grid view.
            self.book = Book {
                runtime,
                ..Default::default()
            };
            self.notice.clear();
        }
    }

    fn grid_action(&mut self, index: usize, action: grid::Action) {
        let b = &mut self.book;
        if b.job.is_some() {
            return;
        }
        let state = b.runtime.shared_snapshot();
        let Some(cell) = state.cells.get(index).cloned() else {
            return;
        };
        let Some(table) = &cell.table else { return };
        let mut page = b
            .pages
            .get(&index)
            .filter(|v| v.cell.as_ptr() == Arc::as_ptr(&cell))
            .map(|v| v.page)
            .unwrap_or_default();
        match action {
            grid::Action::Move(key) => {
                page.step(key, table);
                if let Some(update) = b.pages.get_mut(&index)
                    && update.cell.as_ptr() == Arc::as_ptr(&cell)
                    && update.page.same_rows(page)
                {
                    update.page = page;
                    return;
                }
            }
            grid::Action::Sort(column) => page.sort(column),
            grid::Action::Export => (),
            grid::Action::ToggleRows => return, // Only inline previews expand.
        }
        let export = matches!(action, grid::Action::Export);
        self.start_grid_job(move || {
            let (rows, notice) = table::load(page, &cell, export)?;
            Ok(GridUpdate {
                index,
                cell: Arc::downgrade(&cell),
                page,
                rows,
                notice,
            })
        });
    }

    fn start_grid_job(
        &mut self,
        work: impl FnOnce() -> anyhow::Result<GridUpdate> + Send + 'static,
    ) {
        // Reserve delivery before starting a side effect. Closing Code may drop
        // the page handle but must not cancel a queued export or lose its path.
        let report = if let Some(tx) = &self.tabs.drafts.reports {
            let Ok(slot) = tx.clone().try_reserve_owned() else {
                self.notice =
                    "Return to chat to read pending table results before continuing".into();
                return;
            };
            Some(slot)
        } else {
            None
        };
        let mode = self.runtime().mode();
        self.notice = "Reading result…".into();
        self.book.job = Some(tokio::task::spawn_blocking(move || {
            let result = work();
            if let Some(slot) = report {
                match &result {
                    Ok(update) if update.notice.is_empty() => (),
                    Ok(update) => {
                        slot.send(format!("{} · {}", mode.label(), update.notice));
                    }
                    Err(error) => {
                        slot.send(format!("{} · Table: {error}", mode.label()));
                    }
                }
            }
            result
        }));
    }

    pub(super) fn repl_input(&mut self, event: Event) -> Option<Intent> {
        let b = &mut self.book;
        if b.confirm_pop {
            b.confirm_pop = false;
            match event {
                Event::Key(k) if k.code == Key::Char('y') => {
                    return Some(Intent::Send(Command::Pop));
                }
                Event::Mouse(m)
                    if m.kind == Mouse::Down(MouseButton::Left)
                        && b.pop.contains(Position::new(m.column, m.row)) =>
                {
                    return Some(Intent::Send(Command::Pop));
                }
                Event::Mouse(m) if m.kind != Mouse::Down(MouseButton::Left) => b.confirm_pop = true,
                Event::Resize(..) => b.confirm_pop = true,
                _ => (),
            }
            return None;
        }
        match event {
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    Mouse::ScrollDown | Mouse::ScrollUp => {
                        let step = if m.kind == Mouse::ScrollUp { -3 } else { 3 };
                        if b.env.contains(pos) {
                            b.env_scroll = b.env_scroll.saturating_add_signed(step);
                        } else {
                            b.offset = b
                                .offset
                                .saturating_add_signed(-isize::from(step))
                                .min(b.limit);
                        }
                    }
                    Mouse::Down(MouseButton::Left) => {
                        b.filtering = b.filter_box.contains(pos);
                        if let Some(&(_, index, key)) =
                            b.controls.iter().find(|(rect, _, _)| rect.contains(pos))
                        {
                            self.grid_action(index, key);
                            return None;
                        }
                        if b.editor.contains(pos) && !self.pending && !self.view_only {
                            let (y, x) = self.field.scroll_offset();
                            let at = self.field.screen_to_data(
                                usize::from(y) + usize::from(pos.y - b.editor.y),
                                usize::from(x) + usize::from(pos.x - b.editor.x),
                            );
                            self.field.cancel_selection();
                            self.field.move_cursor(ratatui_textarea::CursorMove::Jump(
                                at.0 as u16,
                                at.1 as u16,
                            ));
                        }
                        if b.history_button.contains(pos) {
                            return self.history();
                        }
                        if b.env_button.contains(pos) {
                            b.hide_env = !b.hide_env;
                        }
                        if b.pop.contains(pos) && !self.pending && !self.view_only {
                            b.confirm_pop = true;
                        }
                        if self.action.contains(pos) {
                            return self.activate();
                        }
                        if self.body.contains(pos)
                            && let Some(&(_, i)) = b.headers.iter().find(|(y, _)| *y == pos.y)
                            && !b.folded.remove(&i)
                        {
                            b.folded.insert(i);
                        }
                    }
                    _ => (),
                }
            }
            Event::Key(k) if b.filtering => {
                match k.code {
                    Key::Esc => {
                        b.filter.clear();
                        b.filtering = false;
                    }
                    Key::Enter => b.filtering = false,
                    Key::Backspace => {
                        b.filter.pop();
                    }
                    Key::Char(c) => b.filter.push(c),
                    _ => (),
                }
                b.env_scroll = 0;
            }
            Event::Key(k) => match k.code {
                Key::Esc => return Some(Intent::Chat),
                Key::F(6) => return self.history(),
                Key::F(7) => b.hide_env = !b.hide_env,
                Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::Home
                | Key::End
                | Key::Char('e' | 'E')
                    if (k.modifiers == KeyModifiers::ALT
                        || (matches!(k.code, Key::Char('e' | 'E'))
                            && k.modifiers == KeyModifiers::ALT | KeyModifiers::SHIFT))
                        && !b.controls.is_empty() =>
                {
                    if let Some(&(_, index, _)) = b.controls.last() {
                        let action = if matches!(k.code, Key::Char('e' | 'E')) {
                            grid::Action::Export
                        } else {
                            grid::Action::Move(k.code)
                        };
                        self.grid_action(index, action);
                    }
                }
                Key::PageUp => {
                    b.offset = b
                        .offset
                        .saturating_add(usize::from(self.body.height.max(1)))
                        .min(b.limit)
                }
                Key::PageDown => {
                    b.offset = b
                        .offset
                        .saturating_sub(usize::from(self.body.height.max(1)))
                }
                Key::Enter if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    return self.activate();
                }
                Key::Tab
                    if !self.pending
                        && !self.view_only
                        && editor::accept(
                            &mut self.field,
                            &b.runtime.shared_snapshot(),
                            b.runtime.mode(),
                        ) =>
                {
                    self.notice.clear();
                }
                _ if !self.pending && !self.view_only => {
                    self.notice.clear();
                    self.field.input(k);
                }
                _ => (),
            },
            Event::Paste(s) if b.filtering => {
                b.filter.push_str(&clean(&s).replace('\n', " "));
                b.env_scroll = 0;
            }
            Event::Paste(s) if !self.pending && !self.view_only => {
                self.notice.clear();
                self.field.insert_str(s);
            }
            _ => (),
        }
        None
    }
    fn history(&mut self) -> Option<Intent> {
        self.book.history = true;
        self.tail = true;
        Some(Intent::Refresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reattach_preserves_same_runtime_but_retires_previous_session_jobs() {
        let mode = "sql".parse().expect("provider id");
        let first = NotebookView::empty(mode);
        let mut view = Inspector::default();
        view.attach(first.clone());
        view.book.last = 1;
        view.book.folded.insert(0);
        view.notice = "Reading result…".into();
        view.start_grid_job(|| anyhow::bail!("previous session"));
        tokio::task::yield_now().await;
        view.attach(first);
        assert!(view.book.job.is_some());
        assert_eq!(view.book.last, 1);
        view.attach(NotebookView::empty(mode));
        assert!(view.book.job.is_none());
        assert!(view.book.folded.is_empty());
        assert_eq!(view.book.last, 0);
        assert!(view.notice.is_empty());
    }
}
