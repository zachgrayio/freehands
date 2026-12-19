//! Session tools paint into the existing grid. Input is exclusive: while a
//! page is visible, no keystrokes or clicks reach the chat behind it.
mod activity;
mod editor;
use super::feed::fold::ocaml::Cell as Syntax;
mod data;
mod notebook;
mod processes;
mod transcript;
use super::{clean, theme::Palette};
use crossterm::event::{Event, KeyCode as Key, KeyModifiers, MouseButton, MouseEventKind as Mouse};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};
use ratatui_textarea::TextArea;
use std::sync::Arc;
use tokio::task::JoinSet;
use {
    super::host::Tab,
    freehands::{peer::PeerView, session::Meta},
    ratatui_textarea::WrapMode,
    std::path::PathBuf,
};

#[derive(Clone, Default)]
enum Link {
    #[default]
    None,
    Remove {
        index: usize,
        revision: [u8; 32],
        paired: bool,
    },
    Turn(usize),
}
#[derive(Clone)]
struct Row {
    label: String,
    body: Arc<str>,
    code: Option<(std::ops::Range<usize>, &'static str)>,
    raw: Option<Arc<str>>,
    raw_syntax: Arc<std::sync::OnceLock<Syntax>>,
    syntax: Arc<std::sync::OnceLock<Syntax>>,
    key: String,
    link: Link,
    live: bool,
}
impl Row {
    fn new(label: impl AsRef<str>, body: String) -> Self {
        Self {
            label: clean(label.as_ref()).replace(['\n', '\t'], " "),
            body: clean(&body).into(),
            code: None,
            raw: None,
            raw_syntax: Default::default(),
            syntax: Default::default(),
            key: String::new(),
            link: Link::None,
            live: false,
        }
    }
    fn code(mut self, source: &str, ext: &'static str) -> Self {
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
    fn json(label: String, body: String) -> Self {
        let mut row = Self::new(label, body);
        row.code = Some((0..row.body.len(), "json"));
        row
    }
    fn record(&mut self, value: &serde_json::Value) {
        let raw = transcript::pretty(value);
        if self.body.trim().is_empty() {
            self.body = raw.into();
            self.code = Some((0..self.body.len(), "json"));
        } else {
            self.raw = Some(raw.into());
        }
    }
    fn lines(&self, p: Palette, raw: bool) -> Vec<Line<'_>> {
        if raw && let Some(json) = &self.raw {
            return self
                .raw_syntax
                .get_or_init(|| Syntax::syntax(json.to_string(), "json"))
                .lines(p);
        }
        if let Some((range, ext)) = &self.code {
            let syntax = self.syntax.get_or_init(|| {
                let s = &self.body[range.clone()];
                if *ext == "ml" {
                    Syntax::new(s)
                } else {
                    Syntax::syntax(s.into(), ext)
                }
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
            return super::markdown::outbox(&self.body, p).lines;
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
#[derive(Default)]
struct Page {
    title: String,
    rows: Vec<Row>,
    roots: Vec<Arc<processes::Node>>,
}
impl Page {
    fn new(title: String) -> Self {
        Self {
            title,
            ..Self::default()
        }
    }
}

pub(super) enum Command {
    Delete(usize, [u8; 32]),
    Eval(String),
    Pop,
    Jump(usize),
}
impl Command {
    pub async fn run(
        self,
        a: &mut freehands::agent::Agent,
        feed: &mut super::Feed,
        cancel: tokio_util::sync::CancellationToken,
    ) -> anyhow::Result<String> {
        match self {
            Command::Delete(i, revision) => {
                a.session.remove_context_item(i, revision).await?;
                Ok("Saved transcript.json · chat history unchanged".into())
            }
            Command::Eval(code) => {
                let exit = a.user_cell(&code, cancel).await?;
                anyhow::ensure!(exit == 0, "Evaluation failed · draft retained");
                Ok(String::new())
            }
            Command::Pop => {
                anyhow::ensure!(a.pop_cell(cancel).await? == 0, "Could not pop cell");
                Ok("Bindings restored · file and process effects remain".into())
            }
            Command::Jump(turn) => {
                feed.jump_turn(turn);
                Ok(String::new())
            }
        }
    }
}
pub(super) enum Intent {
    Chat,
    Resume(String),
    Send(Command),
    Refresh,
}

#[derive(Default)]
pub(super) struct Inspector {
    pub tab: Tab,
    processes: data::Cache,
    tree: processes::Tree,
    page: Page,
    feeds: activity::Feeds,
    loading: JoinSet<anyhow::Result<Page>>,
    selected: usize,
    top: usize,
    scroll: u16,
    limit: u16,
    divider: Rect,
    dragging: bool,
    split: Option<(u16, u16)>,
    list: Rect,
    info: Rect,
    body: Rect,
    action: Rect,
    book: notebook::Book,
    confirm: bool,
    ocaml: bool,
    field: TextArea<'static>,
    pub notice: String,
    pub pending: bool,
    tail: bool,
    raw: bool,
    interaction: super::interaction::Interaction,
    selection: Rect,
    notice_area: Rect,
}
impl Inspector {
    // Keep the editor, not a second copy of the session journal, when
    // navigating away. A pending evaluation cannot erase a newer draft.
    pub fn leave_notebook(&mut self) -> TextArea<'static> {
        std::mem::take(&mut self.field)
    }
    pub fn enter_notebook(&mut self, field: TextArea<'static>, pending: bool) {
        self.field = field;
        self.pending = pending;
        self.field.set_wrap_mode(WrapMode::WordOrGlyph);
        self.field
            .set_placeholder_text("Evaluate an OCaml phrase ending in ;;");
    }
    pub fn open(&mut self, tab: Tab, ocaml: bool) {
        let clipboard = std::mem::take(&mut self.interaction.clipboard);
        *self = Self {
            tab,
            split: self.split,
            ocaml: ocaml && tab == Tab::Notebook,
            tail: matches!(tab, Tab::Context | Tab::Notebook | Tab::Edits | Tab::Trace),
            ..Default::default()
        };
        self.interaction.clipboard = clipboard;
    }
    pub fn load(
        &mut self,
        home: PathBuf,
        meta: Option<Meta>,
        prefix: String,
        peers: Option<&PeerView>,
    ) {
        if !self.loading.is_empty() || self.confirm {
            return;
        }
        let tab = self.tab;
        match tab {
            Tab::Chat => return,
            Tab::Notebook if self.ocaml && !self.book.history => return,
            Tab::Outbox => {
                let next = self.feeds.load(peers);
                let previous = self.page.rows.get(self.selected);
                self.selected = previous
                    .and_then(|old| next.rows.iter().position(|r| r.key == old.key))
                    .unwrap_or_default();
                if previous.map(|r| &r.body) != next.rows.get(self.selected).map(|r| &r.body) {
                    self.scroll = 0;
                }
                self.page = next;
                return;
            }
            _ => (),
        }
        let processes = self.processes.clone();
        self.loading.spawn_blocking(move || {
            if tab == Tab::Processes {
                return data::processes(&home, &processes);
            }
            let m = meta.ok_or_else(|| anyhow::anyhow!("No session selected"))?;
            data::session(&home.join("sessions").join(&m.id), &m, tab, prefix)
        });
    }
    pub async fn loaded(&mut self) {
        let job = tokio::select! {
            _=self.book.draft.ready()=>return,
            job=self.loading.join_next(), if !self.loading.is_empty()=>job,
        };
        let Some(job) = job else {
            return std::future::pending().await;
        };
        if self.confirm {
            return;
        }
        match job.map_err(anyhow::Error::from).and_then(|r| r) {
            Ok(page) => {
                let last = page.rows.len().saturating_sub(1);
                if self.tail {
                    self.selected = last;
                    self.scroll = 0;
                    self.tail = false;
                }
                self.selected = self.selected.min(last);
                if self.tab == Tab::Processes {
                    self.tree.rebuild(&page.roots);
                }
                self.page = page;
            }
            Err(e) => {
                self.tree.rebuild(&[]);
                self.page = Page::new(clean(&format!("Cannot load: {e:#}")));
            }
        }
    }
    pub fn complete(&mut self, result: anyhow::Result<String>, eval: bool) {
        self.pending = false;
        self.loading = JoinSet::new();
        if self.ocaml {
            self.book.offset = 0;
        }
        if result.is_ok() && eval {
            self.field.select_all();
            self.field.cut();
            self.tail = true;
        }
        self.notice = match result {
            Ok(note) => note,
            Err(e) => clean(&format!("{e:#}")),
        };
    }
}
impl Inspector {
    fn link(&self) -> Link {
        self.page
            .rows
            .get(self.selected)
            .map(|r| r.link.clone())
            .unwrap_or_default()
    }
    fn activate(&mut self) -> Option<Intent> {
        if self.pending {
            return None;
        }
        match self.link() {
            Link::Remove {
                index, revision, ..
            } if self.confirm => {
                self.confirm = false;
                Some(Intent::Send(Command::Delete(index, revision)))
            }
            Link::Remove { .. } => {
                self.confirm = true;
                None
            }
            Link::Turn(n) => Some(Intent::Send(Command::Jump(n))),
            _ if self.ocaml => {
                let code = self.field.lines().join("\n");
                if code.trim().is_empty() {
                    return None;
                }
                Some(Intent::Send(Command::Eval(code)))
            }
            _ => None,
        }
    }
    fn select(&mut self, n: usize) {
        self.raw = false;
        self.selected = n.min(self.page.rows.len().saturating_sub(1));
        self.scroll = 0;
        self.notice.clear();
    }
    pub fn input(&mut self, event: Event) -> Option<Intent> {
        if matches!(&event, Event::Key(k) if k.kind == crossterm::event::KeyEventKind::Release) {
            return None;
        }
        let live = self.ocaml && !self.book.history;
        let panes = if live {
            [self.body, self.book.env, self.book.editor]
        } else {
            [self.list, self.info, self.body]
        };
        self.interaction
            .pane_drag(&event, &panes, &mut self.selection);
        if self.tab == Tab::Processes {
            return self.process_input(event);
        }
        if !live
            && !self.confirm
            && let Event::Key(k) = &event
            && let Some(row) = self.page.rows.get(self.selected)
        {
            if k.code == Key::F(2) && row.raw.is_some() {
                self.raw = !self.raw;
                self.scroll = 0;
                return None;
            }
            if matches!(k.code, Key::Char('c' | 'C'))
                && k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
            {
                let source = if self.tab == Tab::Outbox && !self.feeds.participants_focused() {
                    self.feeds.focused_text()?
                } else if self.raw {
                    row.raw.as_deref().unwrap_or(&row.body)
                } else if let Some((range, _)) = &row.code {
                    &row.body[range.clone()]
                } else {
                    &row.body
                };
                self.notice = self.interaction.copy_notice(source);
                return None;
            }
        }
        if self.tab == Tab::Outbox && self.feeds.input(&event, self.list.union(self.info)) {
            return None;
        }
        if self.tab == Tab::Notebook && self.ocaml {
            if !self.book.history {
                return self.repl_input(event);
            }
            if matches!(&event, Event::Key(k) if matches!(k.code,Key::Esc|Key::F(6)))
                || matches!(&event,Event::Mouse(m) if m.kind==Mouse::Down(MouseButton::Left) && self.book.history_button.contains(Position::new(m.column,m.row)))
            {
                self.book.history = false;
                return None;
            }
        }
        if self.confirm {
            match event {
                Event::Key(k) if k.code == Key::Char('y') => return self.activate(),
                Event::Mouse(m) if m.kind == Mouse::Down(MouseButton::Left) => {
                    if self.action.contains(Position::new(m.column, m.row)) {
                        return self.activate();
                    }
                    self.confirm = false;
                }
                Event::Key(_) => self.confirm = false,
                _ => (),
            }
            return None;
        }
        match event {
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    Mouse::Down(MouseButton::Left) if self.divider.contains(pos) => {
                        self.dragging = true
                    }
                    Mouse::Drag(MouseButton::Left) if self.dragging => {
                        let width = self.list.width + self.body.width;
                        let min = 10.min(width / 4);
                        self.split = Some((m.column.clamp(min, width - min), width.max(1)));
                    }
                    Mouse::Up(MouseButton::Left) => self.dragging = false,
                    Mouse::Down(MouseButton::Left) if self.action.contains(pos) => {
                        return self.activate();
                    }
                    Mouse::Down(MouseButton::Left) if self.list.contains(pos) => {
                        let idx = self.top + usize::from(m.row - self.list.y);
                        if idx < self.page.rows.len() {
                            self.select(idx);
                        }
                    }
                    Mouse::ScrollDown | Mouse::ScrollUp => {
                        let step = if m.kind == Mouse::ScrollUp { -1 } else { 1 };
                        if self.list.contains(pos) {
                            self.select(self.selected.saturating_add_signed(step));
                        } else {
                            self.scroll = self.scroll.saturating_add_signed(step as i16);
                        }
                    }
                    _ => (),
                }
            }
            Event::Key(k) => match k.code {
                Key::Esc => return Some(Intent::Chat),
                Key::F(5) => return Some(Intent::Refresh),
                Key::PageDown => {
                    self.scroll = self
                        .scroll
                        .saturating_add(self.body.height.saturating_sub(1))
                }
                Key::PageUp => {
                    self.scroll = self
                        .scroll
                        .saturating_sub(self.body.height.saturating_sub(1))
                }
                Key::Up => self.select(self.selected.saturating_sub(1)),
                Key::Down => self.select(self.selected + 1),
                Key::Home => self.select(0),
                Key::End => self.select(usize::MAX),
                Key::Enter if !self.ocaml => {
                    return self.activate();
                }
                Key::Delete if matches!(self.link(), Link::Remove { .. }) => {
                    return self.activate();
                }
                _ => (),
            },
            _ => (),
        }
        None
    }
    pub fn draw(&mut self, (w, h): (u16, u16), p: Palette) -> Buffer {
        let mut buf = self.frame(w, h, p);
        if let Some(note) = self
            .interaction
            .paint_selection(&mut buf, p, self.selection)
        {
            self.notice = note;
            Block::new().bg(p.base).render(self.notice_area, &mut buf);
            Line::raw(&self.notice)
                .fg(p.good)
                .render(self.notice_area, &mut buf);
        }
        buf
    }
    fn frame(&mut self, w: u16, h: u16, p: Palette) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        let area = buf.area;
        Block::new().bg(p.base).fg(p.text).render(area, &mut buf);
        if self.ocaml && !self.book.history {
            return self.draw_repl(buf, p);
        }
        if self.tab == Tab::Processes {
            self.draw_processes(&mut buf, p);
            return buf;
        }
        let [head, main, foot] = Layout::vertical([
            Constraint::Length(if self.ocaml { 2 } else { 1 }),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .areas(area);

        let (left, total) = self.split.unwrap_or((39, 100));
        let width = (u32::from(main.width.saturating_sub(1)) * u32::from(left))
            .div_ceil(u32::from(total)) as u16;
        let [list, divider, body] = Layout::horizontal([
            Constraint::Length(width),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(main);
        self.divider = divider;
        if !divider.is_empty() {
            let edge = if self.dragging { p.accent } else { p.edge };
            for y in divider.rows() {
                let grip = y.y == divider.y + divider.height / 2;
                Line::raw(if grip { "↔" } else { "│" })
                    .fg(edge)
                    .render(y, &mut buf);
            }
        }
        let (list, info) = if self.tab == Tab::Outbox && list.height >= 7 {
            let height = (self.page.rows.len() as u16)
                .min(list.height.saturating_mul(2) / 3)
                .max(1);
            let [rows, info] =
                Layout::vertical([Constraint::Length(height), Constraint::Min(0)]).areas(list);
            (rows, info)
        } else {
            (list, Rect::default())
        };
        self.info = info;
        self.list = list;
        self.body = body;
        let title = if self.page.title.is_empty() {
            "Loading…"
        } else {
            &self.page.title
        };
        Paragraph::new(title)
            .fg(p.accent)
            .bold()
            .render(head, &mut buf);
        if self.ocaml {
            self.book.history_button = Rect::new(0, head.y + 1, 16, 1).intersection(head);
            Line::raw("Back to live  F6")
                .fg(p.accent)
                .underlined()
                .render(self.book.history_button, &mut buf);
        }
        let count = usize::from(list.height).max(1);
        self.top = self
            .top
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(count))
            .min(self.page.rows.len().saturating_sub(count));
        Block::new().bg(p.panel).render(list, &mut buf);
        for (i, row) in self.page.rows.iter().enumerate().skip(self.top).take(count) {
            let mut line = Line::raw(row.label.as_str());
            if i == self.selected {
                let color = if self.tab == Tab::Outbox && !self.feeds.participants_focused() {
                    p.muted
                } else {
                    p.accent
                };
                line = line.bg(color).fg(p.base).bold();
            } else if row.live {
                line = line.fg(p.good).bold();
            }
            line.render(
                Rect::new(list.x, list.y + (i - self.top) as u16, list.width, 1).intersection(list),
                &mut buf,
            );
        }
        if self.tab == Tab::Outbox {
            let row = self.page.rows.get(self.selected);
            self.feeds.filter(row);
            self.feeds.draw(body, p, &mut buf);
            if let Some(row) = row {
                let text = Paragraph::new(row.body.as_ref())
                    .fg(p.muted)
                    .wrap(Wrap { trim: false });
                self.scroll = self.scroll.min(
                    text.line_count(info.width)
                        .saturating_sub(info.height.into())
                        .min(u16::MAX as usize) as u16,
                );
                text.scroll((self.scroll, 0)).render(info, &mut buf);
            }
        } else if let Some(row) = self.page.rows.get(self.selected) {
            let text = Paragraph::new(row.lines(p, self.raw)).wrap(Wrap { trim: false });
            self.limit = text
                .line_count(body.width)
                .saturating_sub(body.height.into())
                .min(usize::from(u16::MAX)) as u16;
            self.scroll = self.scroll.min(self.limit);
            text.scroll((self.scroll, 0)).render(body, &mut buf);
        } else if self.loading.is_empty() {
            Paragraph::new("No records yet")
                .fg(p.muted)
                .render(body, &mut buf);
        }
        let button = match self.link() {
            Link::Remove { .. } if self.confirm => " Confirm delete (Y) ",
            Link::Remove { .. } => " Delete item… ",
            Link::Turn(_) => " Show turn in chat ",
            _ => "",
        };
        let [notice, actions] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
        let [action, help] =
            Layout::horizontal([Constraint::Length(button.len() as u16), Constraint::Min(0)])
                .areas(actions);
        self.action = action;
        self.notice_area = notice;
        let note = if self.confirm {
            if matches!(self.link(), Link::Remove { paired: true, .. }) {
                "Delete call AND output from transcript.json? Esc cancels. Chat history stays."
            } else {
                "Delete from transcript.json? Esc cancels. Chat history stays."
            }
        } else if self.pending {
            "Waiting for the agent…"
        } else if self.tab == Tab::Notebook && !self.ocaml && self.notice.is_empty() {
            "Read only · start with --tool ocaml to use the REPL"
        } else {
            &self.notice
        };
        Line::raw(note).fg(p.warn).render(notice, &mut buf);
        Line::raw(button)
            .fg(p.base)
            .bg(if self.confirm { p.warn } else { p.accent })
            .bold()
            .render(action, &mut buf);
        let hint = if self.tab == Tab::Outbox {
            "Tab pane · ↑↓ item · PgUp/Dn read"
        } else if self.ocaml {
            "↑↓ history · Ctrl+C copy"
        } else if self
            .page
            .rows
            .get(self.selected)
            .is_some_and(|r| r.raw.is_some())
        {
            if self.raw {
                "F2 detail · Ctrl+C copy"
            } else {
                "F2 JSON · Ctrl+C copy"
            }
        } else {
            "↑↓ select · PgUp/Dn read"
        };
        let back = if self.ocaml { "live" } else { "chat" };
        Line::raw(format!("  {hint} · Drag ↔ · F5 refresh · Esc {back}"))
            .fg(p.muted)
            .render(help, &mut buf);
        buf
    }
}

impl super::Ui {
    pub(super) async fn browse(
        &mut self,
        tab: Tab,
        a: &mut freehands::agent::Agent,
        keys: &mut super::EventStream,
        term: &mut super::Terminal,
    ) -> anyhow::Result<bool> {
        #[cfg(feature = "gui")]
        if let super::Terminal::Native { panel, .. } = term {
            panel.show(tab);
            return Ok(false);
        }
        let mut browser = Inspector::default();
        browser.open(tab, a.settings.tool == freehands::shell::ToolMode::Ocaml);
        if browser.ocaml {
            browser.attach(a.notebook_view());
            browser.enter_notebook(std::mem::take(&mut self.notebook_draft), false);
        }
        let peers = a.peer_view();
        let watching = matches!(tab, Tab::Outbox | Tab::Processes);
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.reset();
        let mut refresh = true;
        browser.interaction.clipboard = std::mem::take(&mut self.interaction.clipboard);
        let draw = |browser: &mut Inspector, term: &mut super::Terminal| {
            term.draw(|f| {
                let size = f.area();
                *f.buffer_mut() = browser.draw((size.width, size.height), self.theme.palette());
            })
        };
        loop {
            if refresh {
                let view = peers.as_ref().map(|rx| rx.borrow().clone());
                browser.load(
                    a.settings.home.clone(),
                    Some(a.session.meta.clone()),
                    if tab == Tab::Context {
                        a.context_prefix()
                    } else {
                        String::new()
                    },
                    view.as_ref(),
                );
                refresh = false;
            }
            draw(&mut browser, term)?;
            let event = tokio::select! {
                () = browser.loaded() => continue,
                _ = tick.tick(), if watching => { refresh = true; continue; }
                event = super::next_event(keys) => event,
            };
            let Some(event) = event else { return Ok(true) };
            match browser.input(event?) {
                Some(Intent::Chat) => {
                    if browser.ocaml {
                        self.notebook_draft = browser.leave_notebook();
                    }
                    break;
                }
                Some(Intent::Refresh) => refresh = true,
                Some(Intent::Resume(id)) => {
                    if id != a.session.meta.id {
                        self.switch_session(a, super::prompt::Slash::Resume, &id, keys, term)
                            .await?;
                    }
                    break;
                }
                Some(Intent::Send(command)) => {
                    let eval = matches!(command, Command::Eval(_));
                    let jump = matches!(command, Command::Jump(_));
                    browser.pending = true;
                    draw(&mut browser, term)?;
                    let cancel = tokio_util::sync::CancellationToken::new();
                    // Keep the large evaluation future off the terminal's stack.
                    let mut run = Box::pin(command.run(a, &mut self.feed, cancel.clone()));
                    // Let the runner release workspace claims and finish logging on cancellation.
                    let result = loop {
                        tokio::select! {
                            result = &mut run => break result,
                            _ = tick.tick(), if browser.ocaml => draw(&mut browser,term)?,
                            event = super::next_event(keys) => match event.transpose()? {
                                None => { cancel.cancel(); run.await.ok(); return Ok(true); }
                                Some(Event::Key(k)) if k.code == Key::Esc => cancel.cancel(),
                                Some(Event::Resize(..)) => draw(&mut browser, term)?,
                                _ => (),
                            }
                        }
                    };
                    if jump {
                        break;
                    }
                    browser.complete(result, eval);
                    refresh = true;
                }
                None => (),
            }
        }
        // Keep ownership after returning to chat on X11.
        self.interaction.clipboard = browser.interaction.clipboard;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freehands::session::{Mode, Session};
    #[tokio::test]
    async fn context_and_edits_open_at_the_bottom_but_keep_selection_on_refresh() {
        let mut view = Inspector::default();
        for tab in [Tab::Context, Tab::Edits] {
            view.open(tab, true);
            for expected in [29, 28] {
                view.loading.spawn(async {
                    let mut page = Page::new("test".into());
                    page.rows = (0..30)
                        .map(|i| Row::new(i.to_string(), String::new()))
                        .collect();
                    Ok(page)
                });
                view.loaded().await;
                view.draw((80, 12), super::super::Theme::default().palette());
                assert_eq!(view.selected, expected);
                assert_eq!(view.top + usize::from(view.list.height), 30);
                view.input(Event::Key(Key::Up.into()));
            }
        }
    }

    #[test]
    fn panes_copy_only_their_own_text_and_f2_switches_to_json() {
        use crossterm::event::{KeyEvent, MouseEvent};
        let mut view = Inspector::default();
        view.open(Tab::Trace, false);
        let mut row = Row::new("Label", "let a = 1;;\n界b".into()).code("let a = 1;;", "ml");
        row.record(&serde_json::json!({"command":"let a = 1;;","result":"界b"}));
        view.page.rows.push(row);
        let p = super::super::Theme::Light.palette();
        let draw = |view: &mut Inspector| view.draw((80, 16), p);
        draw(&mut view);
        let (x, y) = (view.body.x, view.body.y);
        let mouse = |kind, column, row| {
            Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            })
        };
        let left = MouseButton::Left;
        view.input(mouse(Mouse::Down(left), x, y));
        view.input(mouse(Mouse::Drag(left), x + 2, y + 1));
        let buf = draw(&mut view);
        assert_eq!(buf[(x, y)].bg, p.accent);
        assert_ne!(buf[(x - 1, y)].bg, p.accent);
        view.input(mouse(Mouse::Up(left), x + 2, y + 1));
        draw(&mut view);
        assert_eq!(view.interaction.clipboard, "let a = 1;;\n界b");
        view.input(mouse(Mouse::Down(left), 0, y));
        view.input(mouse(Mouse::Up(left), x + 5, y));
        draw(&mut view);
        assert_eq!(view.interaction.clipboard, "Label");
        let copy = Event::Key(KeyEvent::new(Key::Char('c'), KeyModifiers::CONTROL));
        view.input(copy.clone());
        assert_eq!(view.interaction.clipboard, "let a = 1;;");
        view.input(Event::Key(Key::F(2).into()));
        assert_eq!(draw(&mut view)[(x, y)].symbol(), "{");
        view.input(copy);
        assert!(view.interaction.clipboard.contains("command"));
    }
    #[test]
    fn repl_edits_multiline_input_and_retains_failed_drafts() {
        let mut view = Inspector::default();
        view.open(Tab::Notebook, true);
        view.enter_notebook(Default::default(), false);
        let p = super::super::Theme::Light.palette();
        for size in [(1, 1), (20, 5), (100, 28)] {
            view.draw(size, p);
        }
        view.input(Event::Paste("let n =".into()));
        view.input(Event::Key(Key::Enter.into()));
        view.input(Event::Paste("42;;".into()));
        view.input(Event::Key(Key::Up.into()));
        assert_eq!(view.field.cursor().0, 0);
        let buf = view.draw((100, 28), p);
        let cell = buf
            .content
            .iter()
            .find(|c| c.symbol() == "╭")
            .expect("composer border");
        assert_eq!(cell.fg, p.edge);
        let run = Event::Key(crossterm::event::KeyEvent::new(
            Key::Enter,
            KeyModifiers::CONTROL,
        ));
        assert!(
            matches!(view.input(run),Some(Intent::Send(Command::Eval(code))) if code=="let n =\n42;;")
        );
        view.complete(Err(anyhow::anyhow!("error")), true);
        view.complete(Ok("Popped".into()), false);
        assert_eq!(view.field.lines(), &["let n =", "42;;"]);
        view.complete(Ok(String::new()), true);
        assert_eq!(view.field.lines(), &[""]);
    }

    #[test]
    fn history_tracks_stack_operations_and_restarts() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let session = Session::open(
            tmp.path(),
            tmp.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let rows = [
            ("let x=1;;", "[new notebook 0]"),
            ("stack", "[cell 0]"),
            ("x true;;", "[cell 1]"),
            ("pop", "[cell 0]"),
            ("2;;", "[cell 0]"),
            ("3;;", "[new notebook 0]"),
        ];
        let log = rows.map(|(cmd,status)|serde_json::json!({"role":"tool","tool":"ocaml","command":cmd,"text":"test","output":format!("result\n{status}")}).to_string()).join("\n");
        std::fs::create_dir_all(&session.dir)?;
        std::fs::write(session.dir.join("journal.jsonl"), log)?;
        let page = data::session(&session.dir, &session.meta, Tab::Notebook, String::new())?;
        let expected = [
            "R1  [1]",
            "R1  Stack",
            "R1  Error",
            "R1  Pop [1]",
            "R1  [1]",
            "R2  [1]",
        ];
        assert_eq!(page.rows.len(), expected.len());
        for (row, prefix) in page.rows.iter().zip(expected) {
            assert!(row.label.starts_with(prefix), "{}", row.label);
            assert!(row.body.ends_with("result"));
        }
        Ok(())
    }

    #[test]
    fn split_drag_and_single_step_navigation_preserve_repl_draft() {
        use crossterm::event::{KeyEvent, KeyEventKind, MouseEvent};
        let mut view = Inspector::default();
        view.open(Tab::Notebook, true);
        view.enter_notebook(Default::default(), false);
        view.input(Event::Paste("let n = 1;;".into()));
        assert!(matches!(
            view.input(Event::Key(Key::F(6).into())),
            Some(Intent::Refresh)
        ));
        assert!(view.book.history);
        view.page.rows = (0..8)
            .map(|i| Row::new(i.to_string(), "line\n".repeat(50)))
            .collect();
        let palette = super::super::Theme::default().palette();
        view.draw((101, 24), palette);
        let mouse = |kind, column| {
            Event::Mouse(MouseEvent {
                kind,
                column,
                row: 3,
                modifiers: KeyModifiers::NONE,
            })
        };
        view.input(Event::Paste("ignored while in History".into()));
        view.input(mouse(Mouse::ScrollDown, 2));
        assert_eq!(view.selected, 1);
        view.input(Event::Key(Key::Down.into()));
        view.input(Event::Key(KeyEvent::new_with_kind(
            Key::Down,
            KeyModifiers::NONE,
            KeyEventKind::Release,
        )));
        assert_eq!(view.selected, 2);
        view.input(Event::Key(Key::Up.into()));
        assert_eq!(view.selected, 1);
        view.input(mouse(Mouse::ScrollUp, 2));
        assert_eq!(view.selected, 0);
        assert_eq!(view.field.lines(), &["let n = 1;;"]);
        view.input(mouse(Mouse::ScrollDown, 95));
        assert_eq!(view.scroll, 1);
        let left = MouseButton::Left;
        view.input(mouse(Mouse::Down(left), view.divider.x));
        view.input(mouse(Mouse::Drag(left), 65));
        view.draw((101, 24), palette);
        assert_eq!(view.divider.x, 65);
        view.input(mouse(Mouse::Drag(left), 20));
        view.input(mouse(Mouse::Up(left), 20));
        view.input(mouse(Mouse::Drag(left), 85));
        view.draw((201, 24), palette);
        assert_eq!(view.divider.x, 40);
        assert_eq!(view.scroll, 1);
    }

    #[test]
    fn outbox_is_a_live_read_only_projection_even_with_ocaml_enabled() {
        use freehands::peer::{Peer, PeerView};
        let mut feed = PeerView {
            local: Peer {
                id: "self".into(),
                ..Default::default()
            },
            own: "**Current plan**".into(),
            peers: vec![Peer {
                id: "12345678".into(),
                instance: "other".into(),
                markdown: "Remote plan".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut browser = Inspector::default();
        browser.open(Tab::Outbox, true);
        browser.load(PathBuf::new(), None, String::new(), Some(&feed));
        browser.draw((100, 24), super::super::Theme::default().palette());
        assert!(!browser.ocaml && browser.action.is_empty());
        for event in [
            Event::Paste("replace".into()),
            Event::Key(Key::Char('x').into()),
            Event::Key(Key::Delete.into()),
            Event::Key(Key::Enter.into()),
            Event::Key(crossterm::event::KeyEvent::new(
                Key::Enter,
                KeyModifiers::CONTROL,
            )),
        ] {
            assert!(browser.input(event).is_none());
        }
        assert!(!browser.confirm && !browser.pending);
        assert_eq!(browser.page.rows[0].label, "All participants");
        browser.input(Event::Key(Key::Down.into()));
        browser.input(Event::Key(Key::Down.into()));
        feed.peers[0].phase = "Updated".into();
        browser.load(PathBuf::new(), None, String::new(), Some(&feed));
        assert!(
            browser.page.rows[browser.selected]
                .label
                .contains("Updated")
        );
        assert!(matches!(browser.link(), Link::None));
    }

    #[tokio::test]
    async fn context_requires_confirmation_and_keeps_a_read_only_prefix() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut s = Session::open(
            tmp.path(),
            tmp.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        s.push(freehands::session::message("user", "test"));
        s.save().await?;
        let mut view = Inspector {
            page: transcript::context(&s.dir, &s.meta, "instructions".into())?,
            ..Default::default()
        };
        let palette = super::super::Theme::default().palette();
        for size in [(1, 1), (10, 4), (120, 30)] {
            view.draw(size, palette);
        }
        let key = |k: Key| Event::Key(k.into());
        assert!(view.input(key(Key::Delete)).is_none() && !view.confirm);
        view.input(key(Key::Down));
        assert!(view.input(key(Key::Delete)).is_none() && view.confirm);
        assert!(view.input(key(Key::Esc)).is_none() && !view.confirm);
        view.input(key(Key::Delete));
        assert!(matches!(
            view.input(key(Key::Char('y'))),
            Some(Intent::Send(Command::Delete(0, _)))
        ));
        Ok(())
    }
    #[tokio::test]
    async fn saved_inspectors_group_by_session_and_link_to_turns() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut s = Session::open(
            tmp.path(),
            tmp.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        s.save().await?;
        let cache = data::Cache::default();
        assert!(data::processes(tmp.path(), &cache)?.roots.is_empty());
        s.journal("user", "first").await?;
        s.journal("assistant", "reply").await?;
        s.journal("user", "second").await?;
        freehands::session::journal::record_diff(
            "diff",
            &s,
            "Change".into(),
            Arc::new("+++ b/src/main.rs\n+line".into()),
            Default::default(),
        )
        .await?;
        let page = data::session(&s.dir, &s.meta, Tab::Edits, String::new())?;
        assert!(matches!(page.rows[0].link, Link::Turn(2)));
        assert!(page.rows[0].label.contains("src/main.rs"));
        s.log(
            "resources",
            serde_json::json!({"output_file":"a","cpu":2.4,"ram":5.6}),
        )
        .await?;
        s.log("tool_call",serde_json::json!({"output_file":"a","command":"echo hello","duration_s":1.2,"exit_code":0})).await?;
        let page = data::processes(tmp.path(), &cache)?;
        assert_eq!(page.roots.len(), 1);
        let job = &page.roots[0].children[0];
        assert_eq!(job.session, s.meta.id);
        assert_eq!(job.cpu, Some(2.4));
        assert_eq!(job.label, "echo hello");
        assert_eq!(
            data::session(&s.dir, &s.meta, Tab::Trace, String::new())?
                .rows
                .len(),
            6
        );
        Ok(())
    }
}
