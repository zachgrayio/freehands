//! One global editor for the desktop surface and the console, independent of
//! the current agent. Only load and explicit Apply touch the filesystem.
mod schema;
#[cfg(test)]
mod tests;
mod view;

use super::{
    clean,
    shared::{syntax::Cell, theme::Theme},
};
use anyhow::{Result, ensure};
use crossterm::event::{
    Event, KeyCode as Key, KeyEventKind, KeyModifiers as Mod, MouseButton, MouseEventKind as Mouse,
};
use freehands::shell::{PendingProvider, ToolMode, VerifiedInstall};
use ratatui::layout::{Position, Rect};
use ratatui_textarea::{CursorMove, TextArea};
use schema::{Field, Kind};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};
use tokio::task::JoinHandle;

#[derive(Default)]
pub(super) struct Menu {
    page: Option<Box<Editor>>,
    job: Option<JoinHandle<Result<Completion>>>,
    committing: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scope {
    Defaults,
    Live,
    Pinned,
}

impl Scope {
    pub fn for_session(auto: bool, pinned: bool) -> Self {
        if pinned {
            Self::Pinned
        } else if auto {
            Self::Live
        } else {
            Self::Defaults
        }
    }
}

pub(super) struct Applied {
    pub theme: Theme,
    pub providers: Option<freehands::agent::PreparedCodeMode>,
}

enum Completion {
    Loaded(Value, Vec<ToolMode>, Vec<PendingProvider>),
    Verified(Box<VerifiedInstall>),
    Prepared(freehands::agent::PreparedCodeMode),
    Applied(Applied),
}

fn save(home: &Path, original: &Value, draft: &Value) -> Result<Theme> {
    let theme = schema::validate(draft, &ToolMode::installed(home))?;
    let _guard = freehands::lock(&home.join("config.lock"))?;
    ensure!(
        freehands::config(home)? == *original,
        "Config changed on disk. Cancel and reopen before applying."
    );
    if original != draft {
        freehands::atomic(&home.join("config.json"), draft)?;
    }
    Ok(theme)
}

impl Drop for Menu {
    fn drop(&mut self) {
        if let Some(job) = &self.job
            && !self.committing
        {
            job.abort();
        }
    }
}

impl Menu {
    pub fn active(&self) -> bool {
        self.page.is_some()
    }
    pub fn open(&mut self, home: &Path, scope: Scope) {
        if self.active() {
            return;
        }
        let home = home.to_owned();
        self.page = Some(Box::new(Editor::new(home.clone(), scope)));
        self.job = Some(tokio::task::spawn_blocking(move || {
            let (mut plugins, pending) = ToolMode::catalog(&home, |_| {})?;
            plugins.extend(pending.iter().map(|p| p.mode));
            Ok(Completion::Loaded(
                freehands::config(&home)?,
                plugins,
                pending,
            ))
        }));
    }
    // Validation is cancellable. Once the atomic write starts, wait for its
    // result before closing so Cancel can never race with a late file write.
    fn commit(&mut self, providers: Option<freehands::agent::PreparedCodeMode>) {
        let Some(page) = &self.page else { return };
        let Some(original) = page.original.clone() else {
            return;
        };
        let draft = page.data.clone();
        let home = page.home.clone();
        self.committing = true;
        self.job = Some(tokio::task::spawn_blocking(move || {
            let theme = save(&home, &original, &draft)?;
            Ok(Completion::Applied(Applied { theme, providers }))
        }));
    }
    pub async fn changed(&mut self) -> Option<Applied> {
        let Some(job) = &mut self.job else {
            return std::future::pending().await;
        };
        // An idle terminal has no redraw timer. Wake it only while installing.
        let installing = self
            .page
            .as_ref()
            .is_some_and(|page| matches!(page.focus, Focus::Install(_, Install::Running(_))));
        let result = tokio::select! {
            done = job => done.map_err(anyhow::Error::from).and_then(|r| r),
            () = tokio::time::sleep(super::chat::SPINNER_TICK), if installing => return None,
        };
        self.job = None;
        self.committing = false;
        let page = self.page.as_mut()?;
        match result {
            Ok(Completion::Loaded(value, plugins, pending)) => {
                page.plugins = plugins;
                page.pending = pending;
                page.original = Some(value.clone());
                page.data = value;
                page.sync_text();
            }
            Ok(Completion::Verified(install)) => {
                // No await between accepting a completed job and publishing it.
                // Cancel drops the job's result instead, even if it just finished.
                match install.publish() {
                    Ok(mode) => {
                        page.pending.retain(|p| p.mode != mode);
                        page.focus = Focus::Form;
                        self.start_apply();
                    }
                    Err(e) => page.failed(e),
                }
            }
            Ok(Completion::Prepared(providers)) => self.commit(Some(providers)),
            Ok(Completion::Applied(applied)) => {
                self.page = None;
                return Some(applied);
            }
            Err(e) => page.failed(e),
        }
        None
    }
    // Ask separately for every pending worker, including selections made in
    // the JSON editor. Never prepare live Auto or save an unresolved draft.
    fn start_apply(&mut self) {
        let Some(page) = &mut self.page else { return };
        let providers = page.configured_providers();
        if let Some(index) = page
            .pending
            .iter()
            .position(|p| page.data["tool"] == p.mode.name() || providers.contains(&p.mode))
        {
            page.focus = Focus::Install(index, Install::Confirm(false));
            page.hits.clear();
            return;
        }
        if page.scope == Scope::Live && page.providers_changed() {
            let providers = (!page.data["auto_providers"].is_null()).then_some(providers);
            let home = page.home.clone();
            self.job = Some(tokio::spawn(async move {
                freehands::agent::PreparedCodeMode::auto(&home, providers)
                    .await
                    .map(Completion::Prepared)
            }));
        } else {
            self.commit(None);
        }
    }
    pub fn input(&mut self, event: Event) {
        if self.committing || matches!(event, Event::Key(k) if k.kind == KeyEventKind::Release) {
            return;
        }
        let Some(page) = &mut self.page else { return };
        if let Some(job) = &self.job {
            let cancel = match event {
                Event::Key(k) => {
                    k.code == Key::Esc
                        || (k.code == Key::Char('d') && k.modifiers.contains(Mod::CONTROL))
                }
                Event::Mouse(m) if m.kind == Mouse::Down(MouseButton::Left) => {
                    page.hits.iter().any(|(r, h)| {
                        matches!(h, Hit::Cancel) && r.contains(Position::new(m.column, m.row))
                    })
                }
                _ => false,
            };
            if cancel {
                job.abort();
                self.job = None;
                if matches!(page.focus, Focus::Install(_, Install::Running(_))) {
                    page.focus = Focus::Form;
                    page.hits.clear();
                    page.message = "Installation canceled. Settings not applied.".into();
                } else {
                    self.page = None;
                }
            }
            return;
        }
        match page.input(event) {
            Ok(Action::Close) => self.page = None,
            Ok(Action::Apply) => self.start_apply(),
            Ok(Action::Install(index)) => {
                let home = page.home.clone();
                let provider = page.pending[index].clone();
                page.focus = Focus::Install(index, Install::Running(Instant::now()));
                page.hits.clear();
                self.job = Some(tokio::spawn(async move {
                    Ok(Completion::Verified(Box::new(
                        provider.verify(&home).await?,
                    )))
                }));
            }
            Err(e) => page.message = clean(&format!("{e:#}")),
            _ => (),
        }
    }
}

enum Action {
    None,
    Close,
    Apply,
    Install(usize),
}
#[derive(PartialEq)]
enum Install {
    Confirm(bool),
    Running(Instant),
    Failed,
}
#[derive(PartialEq)]
enum Focus {
    Form,
    Json,
    Entry,
    Choice(usize),
    Providers(usize),
    Install(usize, Install),
    Confirm,
}
#[derive(Clone, Copy)]
enum Hit {
    Row(usize),
    Option(usize),
    Install,
    Json,
    Edit,
    Apply,
    Cancel,
    Done,
    Back,
    Reset,
}
struct Editor {
    home: PathBuf,
    scope: Scope,
    original: Option<Value>,
    data: Value,
    fields: Vec<Field>,
    plugins: Vec<ToolMode>,
    pending: Vec<PendingProvider>,
    providers: Vec<ToolMode>,
    selected: usize,
    top: usize,
    focus: Focus,
    entry: TextArea<'static>,
    raw: TextArea<'static>,
    syntax: Cell,
    invalid: Option<String>,
    message: String,
    hits: Vec<(Rect, Hit)>,
    form: Rect,
    json: Rect,
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}

impl Editor {
    fn new(home: PathBuf, scope: Scope) -> Self {
        Self {
            home,
            scope,
            original: None,
            data: json!({}),
            fields: Vec::new(),
            plugins: Vec::new(),
            pending: Vec::new(),
            providers: Vec::new(),
            selected: 0,
            top: 0,
            focus: Focus::Form,
            entry: TextArea::default(),
            raw: TextArea::default(),
            syntax: Cell::syntax(String::new(), "json"),
            invalid: None,
            message: String::new(),
            hits: Vec::new(),
            form: Rect::default(),
            json: Rect::default(),
        }
    }
    fn failed(&mut self, e: anyhow::Error) {
        self.message = clean(&format!("{e:#}"));
        if let Focus::Install(i, _) = self.focus {
            self.focus = Focus::Install(i, Install::Failed);
        } else {
            self.focus = Focus::Form;
        }
    }
    fn sync_text(&mut self) {
        let source = format!("{:#}", self.data);
        self.raw = source.lines().collect();
        self.syntax = Cell::syntax(source, "json");
        self.rebuild();
    }
    fn rebuild(&mut self) {
        self.fields = schema::fields(&self.data);
        if let Some(field) = self.fields.iter_mut().find(|f| f.path == ["tool"]) {
            field.kind = Kind::Choice(
                std::iter::once(Value::from("auto"))
                    .chain(self.plugins.iter().map(|m| Value::from(m.name())))
                    .collect(),
            );
        }
        self.selected = self.selected.min(self.fields.len() - 1);
        self.invalid = schema::validate(&self.data, &self.plugins)
            .err()
            .map(|e| clean(&format!("{e:#}")));
    }
    fn configured_providers(&self) -> Vec<ToolMode> {
        if self.data["auto_providers"].is_null() {
            return ToolMode::bundled().collect();
        }
        let mut modes = Vec::new();
        if let Some(ids) = self.data["auto_providers"].as_array() {
            for id in ids {
                if let Some(&mode) = self.plugins.iter().find(|m| id == m.name())
                    && !modes.contains(&mode)
                {
                    modes.push(mode);
                }
            }
        }
        modes
    }
    fn providers_changed(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|o| o["auto_providers"] != self.data["auto_providers"])
    }
    fn dirty(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|o| *o != self.data || self.invalid.is_some())
    }
    fn select(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.fields.len() - 1);
    }
    fn edit(&mut self) {
        let field = &self.fields[self.selected];
        let current = field
            .value(&self.data)
            .filter(|v| !v.is_null())
            .or_else(|| field.spec.get("default"));
        match &field.kind {
            Kind::Group => self.select(1),
            Kind::Providers if self.plugins.is_empty() => {
                self.message = "No installed code providers".into();
            }
            Kind::Providers => {
                self.providers = self.configured_providers();
                self.focus = Focus::Providers(0);
            }
            Kind::Choice(items) => {
                self.focus = Focus::Choice(
                    items
                        .iter()
                        .position(|v| Some(v) == current)
                        .unwrap_or_default(),
                )
            }
            _ => {
                let initial = if matches!(field.kind, Kind::Map) {
                    String::new()
                } else {
                    current
                        .filter(|v| !v.is_null())
                        .map(text)
                        .unwrap_or_default()
                };
                self.entry = TextArea::from([initial]);
                self.entry.move_cursor(CursorMove::End);
                self.focus = Focus::Entry;
            }
        }
    }
    fn change(&mut self, reset: bool) -> Result<()> {
        let field = &self.fields[self.selected];
        let mut path = field.path.clone();
        // Indexing a missing parent creates it. Don't leak partial changes on
        // validation failures or materialize absent defaults on Reset.
        if reset && field.value(&self.data).is_none() {
            self.focus = Focus::Form;
            return Ok(());
        }
        let mut draft = self.data.clone();
        let mut target = &mut draft;
        for key in &path[..path.len() - 1] {
            ensure!(
                target.is_object() || target.is_null(),
                "Repair the parent object in JSON first"
            );
            target = &mut target[key];
        }
        let key = field.name();
        ensure!(
            target.is_object() || target.is_null(),
            "Repair the parent object in JSON first"
        );
        if reset {
            if let Some(obj) = target.as_object_mut() {
                obj.remove(key);
            }
        } else if matches!(field.kind, Kind::Providers) {
            ensure!(
                !self.providers.is_empty(),
                "Select at least one code provider"
            );
            // Opening the picker must not pin a dynamic bundled default.
            if !target[key].is_null() || self.providers != ToolMode::bundled().collect::<Vec<_>>() {
                target[key] = json!(self.providers);
            } else {
                self.focus = Focus::Form;
                return Ok(());
            }
        } else if let (Kind::Choice(items), Focus::Choice(i)) = (&field.kind, &self.focus) {
            target[key] = items[*i].clone();
        } else if matches!(field.kind, Kind::Map) {
            let name = self.entry.lines()[0].trim();
            ensure!(!name.is_empty(), "Enter a name");
            ensure!(
                target[key].is_null() || target[key].is_object(),
                "Repair this map in JSON first"
            );
            ensure!(target[key].get(name).is_none(), "Name already exists");
            target[key][name] = if field.spec["additionalProperties"]["properties"].is_object() {
                json!({})
            } else {
                Value::Null
            };
            path.push(name.into());
        } else {
            target[key] = field.parse(&self.entry.lines().join("\n"))?;
        }
        self.data = draft;
        self.focus = Focus::Form;
        self.sync_text();
        if let Some(i) = self.fields.iter().position(|f| f.path == path) {
            self.selected = i;
            if path.len() > 1 && self.fields[i].value(&self.data).is_some_and(Value::is_null) {
                self.edit();
            }
        }
        Ok(())
    }
    fn apply(&mut self) -> Result<()> {
        match self.focus {
            Focus::Entry | Focus::Providers(_) => self.change(false)?,
            // Merely opening a dropdown (especially workspace trust) is not
            // a decision. Only Enter or a click on an option commits it.
            Focus::Choice(_) => self.focus = Focus::Form,
            Focus::Json => {
                ensure!(
                    self.invalid.is_none()
                        || serde_json::from_str::<Value>(&self.syntax.text)
                            .is_ok_and(|v| v.is_object()),
                    "Fix JSON syntax or cancel"
                );
                self.focus = Focus::Form;
            }
            _ => (),
        }
        Ok(())
    }
    fn input(&mut self, event: Event) -> Result<Action> {
        let key = match &event {
            Event::Key(k) => Some(k.code),
            _ => None,
        };
        let ctrl = matches!(event,Event::Key(k) if k.modifiers.contains(Mod::CONTROL));
        let hit = match event {
            Event::Mouse(m) if m.kind == Mouse::Down(MouseButton::Left) => self
                .hits
                .iter()
                .rev()
                .find(|(r, _)| r.contains(Position::new(m.column, m.row)))
                .map(|(_, h)| *h),
            Event::Mouse(m) if matches!(m.kind, Mouse::ScrollDown | Mouse::ScrollUp) => None,
            Event::Mouse(_) | Event::Resize(..) => return Ok(Action::None),
            _ => None,
        };
        if matches!(hit, Some(Hit::Cancel)) || (ctrl && key == Some(Key::Char('d'))) {
            return Ok(Action::Close);
        }
        if self.original.is_none() {
            return Ok(if key == Some(Key::Esc) {
                Action::Close
            } else {
                Action::None
            });
        }
        if let Focus::Install(index, ref mut state) = self.focus {
            let press = match event {
                Event::Key(k)
                    if k.kind == KeyEventKind::Press && (k.modifiers - Mod::SHIFT).is_empty() =>
                {
                    Some(k.code)
                }
                _ => None,
            };
            if matches!(hit, Some(Hit::Back))
                || matches!(press, Some(Key::Esc | Key::Char('n' | 'N')))
            {
                self.focus = Focus::Form;
            } else if let Install::Confirm(yes) = state {
                // Don't approve from typeahead or a terminal too small to show the prompt.
                if self.hits.iter().any(|(_, hit)| matches!(hit, Hit::Install)) {
                    match press {
                        Some(Key::Tab | Key::BackTab) => *yes = !*yes,
                        Some(Key::Right) => *yes = true,
                        Some(Key::Left) => *yes = false,
                        Some(Key::Enter) if !*yes => self.focus = Focus::Form,
                        Some(Key::Char('y' | 'Y') | Key::Enter) => {
                            return Ok(Action::Install(index));
                        }
                        _ if matches!(hit, Some(Hit::Install)) => {
                            return Ok(Action::Install(index));
                        }
                        _ => (),
                    }
                }
            } else if press == Some(Key::Enter) {
                self.focus = Focus::Form;
            }
            if self.focus == Focus::Form {
                self.hits.clear();
                self.message.clear();
            }
            return Ok(Action::None);
        }
        self.message.clear();
        let apply = matches!(hit, Some(Hit::Apply)) || (ctrl && key == Some(Key::Char('s')));
        if self.focus == Focus::Confirm && !apply {
            if key == Some(Key::Enter) {
                return Ok(Action::Close);
            }
            self.focus = Focus::Form;
            return Ok(Action::None);
        }
        if key == Some(Key::Esc) || matches!(hit, Some(Hit::Back)) {
            match self.focus {
                Focus::Form if self.dirty() => self.focus = Focus::Confirm,
                Focus::Form => return Ok(Action::Close),
                Focus::Json => self.apply()?,
                _ => self.focus = Focus::Form,
            }
            return Ok(Action::None);
        }
        if (matches!(hit, Some(Hit::Reset))
            || (matches!(self.focus, Focus::Providers(_)) && key == Some(Key::Delete)))
            && self.focus != Focus::Json
        {
            self.change(true)?;
            return Ok(Action::None);
        }
        if apply {
            self.apply()?;
            return Ok(if self.invalid.is_none() {
                Action::Apply
            } else {
                Action::None
            });
        }
        if matches!(hit, Some(Hit::Edit | Hit::Json))
            || matches!(key, Some(Key::Tab | Key::BackTab))
        {
            let raw = self.focus == Focus::Json;
            if !raw || !matches!(hit, Some(Hit::Json)) {
                self.apply()?;
            }
            if !raw || matches!(hit, Some(Hit::Json)) {
                self.focus = Focus::Json;
                if let Event::Mouse(m) = event
                    && matches!(hit, Some(Hit::Json))
                {
                    let (y, x) = self.raw.scroll_offset();
                    let pos = self.raw.screen_to_data(
                        usize::from(y) + usize::from(m.row - self.json.y),
                        usize::from(x) + usize::from(m.column - self.json.x),
                    );
                    self.raw
                        .move_cursor(CursorMove::Jump(pos.0 as u16, pos.1 as u16));
                }
            }
            return Ok(Action::None);
        }
        if let Some(Hit::Row(i)) = hit {
            self.apply()?;
            self.selected = i.min(self.fields.len() - 1);
            self.edit();
            return Ok(Action::None);
        }
        let delta = match event {
            Event::Mouse(m) if m.kind == Mouse::ScrollDown => 3,
            Event::Mouse(m) if m.kind == Mouse::ScrollUp => -3,
            _ => match key {
                Some(Key::Down) => 1,
                Some(Key::Up) => -1,
                Some(Key::PageDown) => self.form.height as isize,
                Some(Key::PageUp) => -(self.form.height as isize),
                _ => 0,
            },
        };
        match self.focus {
            Focus::Form => match key {
                Some(Key::Enter | Key::Char(' ')) => self.edit(),
                Some(Key::Delete) => self.change(true)?,
                Some(Key::Home) => self.selected = 0,
                Some(Key::End) => self.selected = self.fields.len() - 1,
                _ => self.select(delta),
            },
            Focus::Providers(i) => {
                if key == Some(Key::Enter) || matches!(hit, Some(Hit::Done)) {
                    self.apply()?;
                } else if key == Some(Key::Char(' ')) || matches!(hit, Some(Hit::Option(_))) {
                    let n = match hit {
                        Some(Hit::Option(n)) => n,
                        _ => i,
                    };
                    self.focus = Focus::Providers(n);
                    let mode = self.plugins[n];
                    if self.providers.contains(&mode) {
                        ensure!(
                            self.providers.len() > 1,
                            "Keep at least one provider enabled"
                        );
                        self.providers.retain(|m| *m != mode);
                    } else {
                        self.providers.push(mode);
                    }
                } else {
                    self.focus = Focus::Providers(
                        i.saturating_add_signed(delta).min(self.plugins.len() - 1),
                    );
                }
            }
            Focus::Choice(i) => {
                if let Some(Hit::Option(n)) = hit {
                    self.focus = Focus::Choice(n);
                    self.change(false)?;
                } else if key == Some(Key::Enter) {
                    self.change(false)?;
                } else if let Kind::Choice(items) = &self.fields[self.selected].kind {
                    self.focus = Focus::Choice(i.saturating_add_signed(delta).min(items.len() - 1));
                }
            }
            Focus::Entry if key == Some(Key::Enter) || matches!(hit, Some(Hit::Done)) => {
                self.apply()?
            }
            Focus::Json | Focus::Entry => {
                let raw = self.focus == Focus::Json;
                let area = if raw { &mut self.raw } else { &mut self.entry };
                let changed = match event {
                    Event::Paste(s) => area.insert_str(if raw {
                        clean(&s)
                    } else {
                        clean(&s).replace('\n', " ")
                    }),
                    Event::Key(_) if ctrl && key == Some(Key::Char('a')) => {
                        area.select_all();
                        false
                    }
                    Event::Key(_) if !raw && ctrl && matches!(key, Some(Key::Char('j' | 'm'))) => {
                        false
                    }
                    _ => area.input(event),
                };
                if raw && changed {
                    self.syntax = Cell::syntax(area.lines().join("\n"), "json");
                    match serde_json::from_str::<Value>(&self.syntax.text) {
                        Ok(v) if v.is_object() => {
                            self.data = v;
                            self.rebuild();
                        }
                        Ok(_) => self.invalid = Some("Expected a config object".into()),
                        Err(e) => self.invalid = Some(e.to_string()),
                    }
                }
            }
            Focus::Confirm | Focus::Install(..) => (),
        }
        Ok(Action::None)
    }
}
