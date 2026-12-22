//! The live worksheet is a read-only projection of the interpreter plus a
//! separate composer. Saved journal rows are only used by History.
mod grid;
mod panes;
mod render;

use super::{Arc, Command, Inspector, Intent, Syntax, clean, editor};
use crossterm::event::{Event, KeyCode as Key, KeyModifiers, MouseButton, MouseEventKind as Mouse};
use freehands::shell::NotebookView;
use ratatui::layout::{Position, Rect};
use std::collections::HashSet;

pub(super) struct GridUpdate {
    index: usize,
    cell: Arc<freehands::shell::NotebookCell>,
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
    pub(super) jobs: tokio::task::JoinSet<anyhow::Result<GridUpdate>>,
    controls: Vec<(Rect, usize, grid::Action)>,
    headers: Vec<(u16, usize)>,
    visible_code: std::collections::HashMap<usize, (Arc<freehands::shell::NotebookCell>, Syntax)>,
    folded: HashSet<usize>,
    last: usize,
    pub(super) offset: usize,
    limit: usize,
}

impl Inspector {
    pub fn attach(&mut self, runtime: NotebookView) {
        self.book.runtime = runtime;
    }

    fn grid_action(&mut self, index: usize, action: grid::Action) {
        let b = &mut self.book;
        if !b.jobs.is_empty() {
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
            .filter(|v| Arc::ptr_eq(&v.cell, &cell))
            .map(|v| v.page)
            .unwrap_or_default();
        match action {
            grid::Action::Move(key) => page.step(key, table),
            grid::Action::Sort(column) => page.sort(column),
            grid::Action::Export => (),
        }
        self.notice = "Reading result…".into();
        b.jobs.spawn_blocking(move || {
            let (rows, notice) = page.load(&cell, matches!(action, grid::Action::Export))?;
            Ok(GridUpdate {
                index,
                cell,
                page,
                rows,
                notice,
            })
        });
    }

    pub(super) fn grid_ready(
        &mut self,
        result: Result<anyhow::Result<GridUpdate>, tokio::task::JoinError>,
    ) {
        match result.map_err(anyhow::Error::from).and_then(|r| r) {
            Ok(update) if update.notice.is_empty() => {
                self.book.pages.insert(update.index, update);
                self.notice.clear();
            }
            Ok(update) => self.notice = update.notice,
            Err(e) => self.notice = format!("Table: {e}"),
        }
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
                | Key::Char('e')
                    if k.modifiers == KeyModifiers::ALT && !b.controls.is_empty() =>
                {
                    if let Some(&(_, index, _)) = b.controls.last() {
                        let action = if k.code == Key::Char('e') {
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
