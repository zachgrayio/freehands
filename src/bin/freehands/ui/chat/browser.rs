//! Shared startup and in-session browser. Keep edits local until Enter confirms.
use super::{EventStream, Terminal, Theme, next_event, theme::Palette, undo::Dialog};
use crate::sessions::{date, single, title};
use anyhow::Result;
use crossterm::event::{
    Event, KeyCode as Key, KeyEventKind, KeyModifiers as Mod, MouseButton, MouseEventKind,
};
use freehands::{
    session::{self, Meta},
    workspace::Deletion,
};
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Paragraph},
};
use ratatui_textarea::TextArea;
use std::path::Path;

struct Browser {
    branches: std::collections::BTreeMap<std::path::PathBuf, String>,
    rows: Vec<Meta>,
    hits: Vec<usize>,
    selected: usize,
    all: bool,
    filter: TextArea<'static>,
    rename: Option<TextArea<'static>>,
    confirm: Option<Dialog>,
    notice: String,
    list: Rect,
    top: usize,
}

enum Action {
    Close,
    Open,
    Rename(String),
    Trash,
    Workspace { folder: bool },
}

impl Browser {
    fn new(rows: Vec<Meta>) -> Self {
        let mut filter = TextArea::default();
        filter.set_placeholder_text("Filter by title, folder, model or ID");
        Self {
            branches: Default::default(),
            rows,
            hits: Vec::new(),
            selected: 0,
            all: false,
            filter,
            rename: None,
            confirm: None,
            notice: String::new(),
            list: Rect::default(),
            top: 0,
        }
    }
    fn refresh(&mut self, cwd: &Path) {
        let q = self.filter.lines()[0].to_lowercase();
        self.hits.clear();
        self.hits
            .extend(self.rows.iter().enumerate().filter_map(|(i, m)| {
                let matches = (self.all || m.cwd == cwd || self.branches.contains_key(&m.cwd))
                    && (q.is_empty()
                        || self
                            .branches
                            .get(&m.cwd)
                            .is_some_and(|b| b.to_lowercase().contains(&q))
                        || m.id.contains(&q)
                        || m.title.to_lowercase().contains(&q)
                        || m.model.to_lowercase().contains(&q)
                        || m.cwd.to_string_lossy().to_lowercase().contains(&q));
                matches.then_some(i)
            }));
        self.selected = self.selected.min(self.hits.len().saturating_sub(1));
    }
    fn row(&self) -> Option<&Meta> {
        self.hits.get(self.selected).map(|i| &self.rows[*i])
    }
    fn input(&mut self, event: Event, cwd: &Path, fork: bool) -> Option<Action> {
        if let Some(dialog) = &mut self.confirm {
            if let Some(yes) = dialog.input(event) {
                self.confirm = None;
                return yes.then_some(Action::Trash);
            }
            return None;
        }
        let page = usize::from(self.list.height / 2).max(1);
        let key = match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => k,
            Event::Paste(t) => {
                self.rename
                    .as_mut()
                    .unwrap_or(&mut self.filter)
                    .insert_str(single(&t));
                if self.rename.is_none() {
                    self.selected = 0;
                    self.refresh(cwd);
                }
                return None;
            }
            Event::Mouse(m) if self.rename.is_none() => {
                match m.kind {
                    MouseEventKind::ScrollUp => self.selected = self.selected.saturating_sub(1),
                    MouseEventKind::ScrollDown => {
                        self.selected = (self.selected + 1).min(self.hits.len().saturating_sub(1))
                    }
                    MouseEventKind::Down(MouseButton::Left)
                        if self.list.contains(Position::new(m.column, m.row)) =>
                    {
                        let i = self.top + usize::from((m.row - self.list.y) / 2);
                        if i < self.hits.len() {
                            self.selected = i;
                        }
                    }
                    _ => (),
                }
                return None;
            }
            _ => return None,
        };
        self.notice.clear();
        let ctrl = key.modifiers.contains(Mod::CONTROL);
        if key.code == Key::Esc || (ctrl && matches!(key.code, Key::Char('c' | 'q'))) {
            return self.rename.take().is_none().then_some(Action::Close);
        }
        if let Some(editor) = &mut self.rename {
            match key.code {
                Key::Enter => {
                    let name = single(editor.lines()[0].trim());
                    if !name.is_empty() {
                        return Some(Action::Rename(name));
                    }
                    self.notice = "Enter a title or press Esc".into();
                }
                Key::Char('a') if ctrl => editor.select_all(),
                _ => {
                    editor.input(key);
                }
            }
            return None;
        }
        match key.code {
            Key::Char('a') if ctrl => {
                self.all = !self.all;
                self.selected = 0;
                self.refresh(cwd);
            }
            Key::Char('r') if ctrl => {
                if let Some(m) = self.row() {
                    let mut editor = TextArea::new(vec![single(&m.title)]);
                    editor.select_all();
                    self.rename = Some(editor);
                }
            }
            Key::Char(c @ ('w' | 'f')) if !fork && ctrl && key.kind == KeyEventKind::Press => {
                return self.row().map(|_| Action::Workspace { folder: c == 'f' });
            }
            Key::Char('d') if ctrl => {
                if let Some(m) = self.row() {
                    self.confirm = Some(Dialog::trash(&m.id, &title(m)));
                }
            }
            Key::Enter => return self.row().map(|_| Action::Open),
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::PageUp => self.selected = self.selected.saturating_sub(page),
            Key::Down | Key::PageDown => {
                let step = if key.code == Key::Down { 1 } else { page };
                self.selected = (self.selected + step).min(self.hits.len().saturating_sub(1));
            }
            _ => {
                if self.filter.input(key) {
                    self.selected = 0;
                    self.refresh(cwd);
                }
            }
        }
        None
    }
    async fn cleanup(
        &mut self,
        home: &Path,
        current: Option<&str>,
        folder: bool,
        theme: Theme,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<bool> {
        let Some(row) = self.row() else {
            return Ok(false);
        };
        let launch = std::env::current_dir()?;
        let plan = Deletion::inspect(home, &launch, row.cwd.clone(), folder, [])?;
        anyhow::ensure!(
            !current.is_some_and(|id| plan.contains(id)),
            "Switch out of this workspace before deleting it"
        );
        let mut dialog = Dialog::workspace(&plan.summary(), folder);
        loop {
            term.draw(|f| {
                self.draw(f, theme.palette(), current.is_none(), false);
                dialog.draw(f, theme.palette());
            })?;
            let Some(event) = next_event(keys).await else {
                anyhow::bail!("Terminal closed")
            };
            match dialog.input(event?) {
                Some(true) => break,
                Some(false) => return Ok(false),
                None => (),
            }
        }
        plan.execute(&launch).await?;
        Ok(true)
    }
    fn draw(&mut self, f: &mut Frame, p: Palette, startup: bool, fork: bool) {
        let screen = f.area();
        f.render_widget(Block::default().bg(p.base), screen);
        let area = screen.inner(Margin::new(2, 1));
        let scope = if self.all {
            "every folder"
        } else {
            "this folder"
        };
        let verb = if fork { "Fork" } else { "Resume" };
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .fg(p.edge)
            .title(
                format!(" {verb} a session · {scope} · {} ", self.hits.len())
                    .fg(p.accent)
                    .bold(),
            );
        let inner = block.inner(area).inner(Margin::new(1, 0));
        f.render_widget(block, area);
        let [field, list, notice, help, workspace] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);
        self.list = list;
        let editing = self.rename.is_some();
        let label = if editing { "Rename: " } else { "Search: " };
        let [label_area, editor_area] =
            Layout::horizontal([Constraint::Length(8), Constraint::Min(0)]).areas(field);
        f.render_widget(label.fg(p.accent), label_area);
        let editor = self.rename.as_mut().unwrap_or(&mut self.filter);
        editor.set_style(Style::new().fg(p.text));
        editor.set_cursor_line_style(Style::default());
        if !editor_area.is_empty() {
            f.render_widget(&*editor, editor_area);
        }
        let page = usize::from(list.height / 2);
        self.top = self
            .top
            .min(self.selected)
            .min(self.hits.len().saturating_sub(page))
            .max((self.selected + 1).saturating_sub(page));
        if self.hits.is_empty() {
            f.render_widget(
                Paragraph::new(if !self.all && self.filter.lines()[0].is_empty() {
                    "None in this folder. Ctrl+A shows every folder."
                } else {
                    "No matches"
                })
                .fg(p.muted),
                list,
            );
        }
        for (i, &at) in self.hits.iter().enumerate().skip(self.top).take(page) {
            let m = &self.rows[at];
            let y = list.y + ((i - self.top) * 2) as u16;
            let selected = i == self.selected;
            let arrow = if selected { "▸ " } else { "  " };
            let badge = self
                .branches
                .get(&m.cwd)
                .filter(|b| **b != m.title)
                .map(|b| format!("[{b}] "))
                .unwrap_or_else(|| {
                    if m.cwd.is_dir() {
                        String::new()
                    } else {
                        "[missing] ".into()
                    }
                });
            let heading = format!("{arrow}{badge}{}", title(m));
            let cost = if !m.cost_unknown && m.cost >= 0.01 {
                format!(" · ${:.2}", m.cost)
            } else {
                String::new()
            };
            let folder = if self.all {
                let mut path = single(&m.cwd.to_string_lossy());
                if let Some((i, c)) = path.char_indices().rev().nth(39) {
                    path.replace_range(..i + c.len_utf8(), "…");
                }
                format!(" · {path}")
            } else {
                String::new()
            };
            let detail = format!(
                "  {} · {} · {} calls{cost} · {}{folder}",
                single(&m.model),
                &m.id[..8],
                m.calls,
                date(m)
            );
            let lines = vec![
                Line::from(if selected {
                    heading.fg(p.accent).bold()
                } else {
                    heading.fg(p.text)
                }),
                Line::from(detail.fg(p.muted)),
            ];
            f.render_widget(
                Paragraph::new(lines).bg(if selected { p.panel } else { p.base }),
                Rect::new(list.x, y, list.width, 2),
            );
        }
        if !self.notice.is_empty() {
            f.render_widget(self.notice.as_str().fg(p.warn), notice);
        } else if editing {
            f.render_widget("Enter save · Esc cancel".fg(p.accent), notice);
        } else if let Some(m) = self.row() {
            let mut path = Line::from(single(&m.cwd.to_string_lossy()).fg(p.muted));
            if path.width() > notice.width as usize {
                path = path.right_aligned();
            }
            f.render_widget(path, notice);
        }
        let scope = if self.all {
            "this folder"
        } else {
            "all folders"
        };
        let esc = if fork {
            "cancel"
        } else if startup {
            "new session"
        } else {
            "back"
        };
        if !editing {
            let enter = if fork { "fork" } else { "open" };
            f.render_widget(
                format!(
                    "Ctrl+A {scope} · Ctrl+R rename · Ctrl+D delete · Enter {enter} · Esc {esc}"
                )
                .fg(p.accent),
                help,
            );
            if !fork {
                f.render_widget(
                    "Workspace: Ctrl+W delete sessions · Ctrl+F delete folder".fg(p.muted),
                    workspace,
                );
            }
        }
        if let Some(dialog) = &mut self.confirm {
            dialog.draw(f, p);
        }
    }
}

pub(super) async fn pick(
    home: &Path,
    cwd: &Path,
    current: Option<&str>,
    fork: bool,
    theme: Theme,
    keys: &mut EventStream,
    term: &mut Terminal,
) -> Result<Option<String>> {
    let root = home.to_owned();
    let mut rows = tokio::task::spawn_blocking(move || session::browse(&root, None)).await??;
    rows.retain(|m| Some(m.id.as_str()) != current);
    anyhow::ensure!(!fork || !rows.is_empty(), "No saved sessions to fork");
    if rows.is_empty() && current.is_none() {
        return Ok(None);
    }
    let mut picker = Browser::new(rows);
    picker.branches = crate::sessions::siblings(cwd);
    picker.refresh(cwd);
    loop {
        term.draw(|f| picker.draw(f, theme.palette(), current.is_none(), fork))?;
        let Some(event) = next_event(keys).await else {
            anyhow::bail!("Terminal closed")
        };
        let Some(action) = picker.input(event?, cwd, fork) else {
            continue;
        };
        let result = match action {
            Action::Close => return Ok(None),
            Action::Open => return Ok(picker.row().map(|m| m.id.clone())),
            Action::Rename(name) => {
                let row = &mut picker.rows[picker.hits[picker.selected]];
                session::rename(home, &row.id, &name).map(|()| {
                    picker.rename = None;
                    row.title = name;
                })
            }
            Action::Workspace { folder } => {
                match picker
                    .cleanup(home, current, folder, theme, keys, term)
                    .await
                {
                    Ok(true) => {
                        picker.rows = session::browse(home, None)?;
                        picker.rows.retain(|m| Some(m.id.as_str()) != current);
                        picker.branches = crate::sessions::siblings(cwd);
                        picker.notice = if folder {
                            "Folder deleted"
                        } else {
                            "Sessions moved to trash"
                        }
                        .into();
                        Ok(())
                    }
                    Ok(false) => Ok(()),
                    Err(e) => Err(e),
                }
            }
            Action::Trash => {
                let at = picker.hits[picker.selected];
                session::trash(home, &picker.rows[at].id).map(|()| {
                    picker.rows.remove(at);
                    picker.notice = "Moved to trash".into();
                })
            }
        };
        if let Err(e) = result {
            picker.notice = single(&e.to_string());
        }
        picker.refresh(cwd);
    }
}
