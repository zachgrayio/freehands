//! Session tools paint into the existing grid. Input is exclusive: while a
//! page is visible, no keystrokes or clicks reach the chat behind it.
mod activity;
mod data;
mod transcript;
use super::{clean, feed::fold::ocaml::Cell, theme::Palette};
use crossterm::event::{Event, KeyCode as Key, KeyModifiers, MouseButton, MouseEventKind as Mouse};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};
use ratatui_textarea::TextArea;
use std::sync::{Arc, OnceLock};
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
    Session(String),
    Turn(usize),
}
#[derive(Clone)]
struct Row {
    label: String,
    body: Arc<str>,
    key: String,
    link: Link,
    live: bool,
    code: Option<String>,
    cell: Arc<OnceLock<Cell>>,
}
impl Row {
    fn new(label: impl AsRef<str>, body: String) -> Self {
        Self {
            label: clean(label.as_ref()).replace(['\n', '\t'], " "),
            body: clean(&body).into(),
            key: String::new(),
            link: Link::None,
            live: false,
            code: None,
            cell: Default::default(),
        }
    }
}
#[derive(Default)]
struct Page {
    title: String,
    rows: Vec<Row>,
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
                Ok(format!("Cell finished · exit {exit}"))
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
    notebook: bool,
    confirm: bool,
    ocaml: bool,
    field: TextArea<'static>,
    pub notice: String,
    pub pending: bool,
    tail: bool,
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
        self.field.set_placeholder_text(
            "OCaml phrase ending in ;;  ·  Ctrl+Enter to run in the live notebook",
        );
    }
    pub fn open(&mut self, tab: Tab, ocaml: bool) {
        *self = Self {
            tab,
            split: self.split,
            notebook: tab == Tab::Notebook,
            ocaml: ocaml && tab == Tab::Notebook,
            tail: matches!(tab, Tab::Notebook | Tab::Trace),
            ..Default::default()
        };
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
        let Some(job) = self.loading.join_next().await else {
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
                } else if self.tab == Tab::Processes
                    && let Some(old) = self.page.rows.get(self.selected)
                    && let Some(i) = page.rows.iter().position(|r| r.key == old.key)
                {
                    self.selected = i;
                }
                self.selected = self.selected.min(last);
                self.page = page;
            }
            Err(e) => self.page = Page::new(clean(&format!("Cannot load: {e:#}"))),
        }
    }
    pub fn complete(&mut self, result: anyhow::Result<String>) {
        self.pending = false;
        self.loading = JoinSet::new();
        if result.is_ok() && self.tab == Tab::Notebook {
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
            Link::Session(id) => Some(Intent::Resume(id)),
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
        self.selected = n.min(self.page.rows.len().saturating_sub(1));
        self.scroll = 0;
        self.notice.clear();
    }
    pub fn input(&mut self, event: Event) -> Option<Intent> {
        if matches!(&event, Event::Key(k) if k.kind == crossterm::event::KeyEventKind::Release) {
            return None;
        }
        if self.tab == Tab::Outbox && self.feeds.input(&event, self.list.union(self.info)) {
            return None;
        }
        let repl = self.ocaml;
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
                Key::Up if !repl || !k.modifiers.contains(KeyModifiers::SHIFT) => {
                    self.select(self.selected.saturating_sub(1))
                }
                Key::Down if !repl || !k.modifiers.contains(KeyModifiers::SHIFT) => {
                    self.select(self.selected + 1)
                }
                Key::Home if !repl => self.select(0),
                Key::End if !repl => self.select(usize::MAX),
                Key::Enter if !repl || k.modifiers.contains(KeyModifiers::CONTROL) => {
                    return self.activate();
                }
                Key::Delete if matches!(self.link(), Link::Remove { .. }) => {
                    return self.activate();
                }
                _ if repl && !self.pending => {
                    self.field.input(k);
                }
                _ => (),
            },
            Event::Paste(s) if repl && !self.pending => {
                self.field.insert_str(s);
            }
            _ => (),
        }
        None
    }
    pub fn draw(&mut self, (w, h): (u16, u16), p: Palette) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        let area = buf.area;
        Block::new().bg(p.base).fg(p.text).render(area, &mut buf);
        let repl = self.ocaml;
        let [head, main, editor, foot] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(if repl { 5 } else { 0 }),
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
            let mut lines = Vec::new();
            if let Some(code) = &row.code {
                let cell = row.cell.get_or_init(|| Cell::new(code));
                let mut offset = 0;
                for part in cell.text.split('\n') {
                    let mut line = Line::default();
                    cell.draw(&mut line, offset, part.len(), p);
                    lines.push(line);
                    offset += part.len() + 1;
                }
                lines.push(Line::default());
            }
            lines.extend(row.body.lines().map(|s| match s.chars().next() {
                Some('+') if matches!(row.link, Link::Turn(_)) => Line::raw(s).fg(p.good),
                Some('-') if matches!(row.link, Link::Turn(_)) => Line::raw(s).fg(p.error),
                _ => Line::raw(s),
            }));
            let text = Paragraph::new(lines).wrap(Wrap { trim: false });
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
        if repl {
            self.field.set_style(Style::new().bg(p.panel).fg(p.text));
            self.field.set_cursor_line_style(Style::new());
            self.field.set_block(
                Block::bordered()
                    .border_style(Style::new().fg(p.edge))
                    .title(" Live REPL · files and bindings can change "),
            );
            (&self.field).render(editor, &mut buf);
        }
        let button = match self.link() {
            Link::Remove { .. } if self.confirm => " Confirm delete (Y) ",
            Link::Remove { .. } => " Delete item… ",
            Link::Turn(_) => " Show turn in chat ",
            Link::Session(_) => " Open session ",
            _ if repl => " Run cell ",
            _ => "",
        };
        let [notice, actions] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
        let [action, help] =
            Layout::horizontal([Constraint::Length(button.len() as u16), Constraint::Min(0)])
                .areas(actions);
        self.action = action;
        let note = if self.confirm {
            if matches!(self.link(), Link::Remove { paired: true, .. }) {
                "Delete call AND output from transcript.json? Esc cancels. Chat history stays."
            } else {
                "Delete from transcript.json? Esc cancels. Chat history stays."
            }
        } else if self.pending {
            "Waiting for the agent…"
        } else if self.notebook && !self.ocaml {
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
        } else if repl {
            "↑↓ cells · Ctrl+Enter run"
        } else {
            "↑↓ select · PgUp/Dn read"
        };
        Line::raw(format!("  {hint} · Drag ↔ · F5 refresh · Esc chat"))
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
            browser.enter_notebook(std::mem::take(&mut self.notebook_draft), false);
        }
        let peers = a.peer_view();
        let watching = matches!(tab, Tab::Outbox | Tab::Processes);
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.reset();
        let mut refresh = true;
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
                    return Ok(false);
                }
                Some(Intent::Refresh) => refresh = true,
                Some(Intent::Resume(id)) => {
                    if id != a.session.meta.id {
                        self.switch_session(a, super::prompt::Slash::Resume, &id, keys, term)
                            .await?;
                    }
                    return Ok(false);
                }
                Some(Intent::Send(command)) => {
                    let jump = matches!(command, Command::Jump(_));
                    browser.pending = true;
                    draw(&mut browser, term)?;
                    let cancel = tokio_util::sync::CancellationToken::new();
                    let run = command.run(a, &mut self.feed, cancel.clone());
                    tokio::pin!(run);
                    // Let the runner release workspace claims and finish logging on cancellation.
                    let result = loop {
                        tokio::select! {
                            result = &mut run => break result,
                            event = super::next_event(keys) => match event.transpose()? {
                                None => { cancel.cancel(); run.await.ok(); return Ok(true); }
                                Some(Event::Key(k)) if k.code == Key::Esc => cancel.cancel(),
                                Some(Event::Resize(..)) => draw(&mut browser, term)?,
                                _ => (),
                            }
                        }
                    };
                    if jump {
                        return Ok(false);
                    }
                    browser.complete(result);
                    refresh = true;
                }
                None => (),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freehands::session::{Mode, Session};
    #[test]
    fn split_drag_and_single_step_navigation_preserve_repl_draft() {
        use crossterm::event::{KeyEvent, KeyEventKind, MouseEvent};
        let mut view = Inspector::default();
        view.open(Tab::Notebook, true);
        view.enter_notebook(Default::default(), false);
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
        view.input(Event::Paste("let n = 1;;".into()));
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
        assert!(!browser.ocaml && !browser.notebook && browser.action.is_empty());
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
        assert!(data::processes(tmp.path(), &cache)?.rows.is_empty());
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
        assert_eq!(page.rows.len(), 2);
        assert!(matches!(&page.rows[1].link,Link::Session(id) if id==&s.meta.id));
        assert!(page.rows[1].body.contains("2.40%") && page.rows[1].body.contains("echo hello"));
        assert_eq!(
            data::session(&s.dir, &s.meta, Tab::Trace, String::new())?
                .rows
                .len(),
            6
        );
        Ok(())
    }
}
