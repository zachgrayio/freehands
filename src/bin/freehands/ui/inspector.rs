//! Session tools paint into the existing grid. Input is exclusive: while a
//! page is visible, no keystrokes or clicks reach the chat behind it.
#[cfg(feature = "gui")]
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
#[cfg(feature = "gui")]
use {
    freehands::{peer::PeerView, session::Meta},
    freehands_gui::Tab,
    ratatui_textarea::WrapMode,
    std::path::PathBuf,
};

#[derive(Clone, Default)]
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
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
    #[cfg(feature = "gui")]
    key: String,
    link: Link,
    live: bool,
    markdown: bool,
    code: Option<String>,
    cell: Arc<OnceLock<Cell>>,
}
impl Row {
    fn new(label: impl AsRef<str>, body: String) -> Self {
        Self {
            label: clean(label.as_ref()).replace(['\n', '\t'], " "),
            body: clean(&body).into(),
            #[cfg(feature = "gui")]
            key: String::new(),
            link: Link::None,
            live: false,
            markdown: false,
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

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(super) enum Command {
    Delete(usize, [u8; 32]),
    Eval(String),
    Jump(usize),
}
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(super) enum Intent {
    Chat,
    Resume(String),
    Send(Command),
    Refresh,
}

#[derive(Default)]
pub(super) struct Inspector {
    #[cfg(feature = "gui")]
    pub tab: Tab,
    #[cfg(feature = "gui")]
    processes: data::Cache,
    page: Page,
    loading: JoinSet<anyhow::Result<Page>>,
    selected: usize,
    top: usize,
    scroll: u16,
    limit: u16,
    list: Rect,
    body: Rect,
    action: Rect,
    notebook: bool,
    confirm: bool,
    ocaml: bool,
    field: TextArea<'static>,
    pub notice: String,
    pub pending: bool,
    #[cfg(feature = "gui")]
    tail: bool,
}
#[cfg(feature = "gui")]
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
                let next = data::outbox(peers);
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
            Tab::Peers => {
                self.page = data::peers(peers);
                self.selected = self.selected.min(self.page.rows.len().saturating_sub(1));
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
                        let step = if m.kind == Mouse::ScrollUp { -3 } else { 3 };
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
                Key::Up if !repl || k.modifiers.contains(KeyModifiers::ALT) => {
                    self.select(self.selected.saturating_sub(1))
                }
                Key::Down if !repl || k.modifiers.contains(KeyModifiers::ALT) => {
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

        let [list, _, body] = Layout::horizontal([
            Constraint::Percentage(39),
            Constraint::Length(2),
            Constraint::Min(1),
        ])
        .areas(main);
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
                line = line.bg(p.accent).fg(p.base).bold();
            } else if row.live {
                line = line.fg(p.good).bold();
            }
            line.render(
                Rect::new(list.x, list.y + (i - self.top) as u16, list.width, 1).intersection(list),
                &mut buf,
            );
        }
        if let Some(row) = self.page.rows.get(self.selected) {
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
            if row.markdown {
                lines = super::markdown::outbox(&row.body, p).lines;
            } else {
                lines.extend(row.body.lines().map(|s| match s.chars().next() {
                    Some('+') if matches!(row.link, Link::Turn(_)) => Line::raw(s).fg(p.good),
                    Some('-') if matches!(row.link, Link::Turn(_)) => Line::raw(s).fg(p.error),
                    _ => Line::raw(s),
                }));
            }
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
        let hint = if repl {
            "Ctrl+Enter run · Alt+↑↓ cells"
        } else {
            "↑↓ select · PgUp/Dn read"
        };
        Line::raw(format!("  {hint} · F5 refresh · Esc chat"))
            .fg(p.muted)
            .render(help, &mut buf);
        buf
    }
}

impl super::Ui {
    pub(super) async fn browse_context(
        &mut self,
        a: &mut freehands::agent::Agent,
        keys: &mut super::EventStream,
        term: &mut super::Terminal,
    ) -> anyhow::Result<bool> {
        #[cfg(feature = "gui")]
        if let super::Terminal::Native { panel, .. } = term {
            panel.show_context();
            return Ok(false);
        }
        let mut browser = Inspector::default();
        loop {
            let (dir, m, prefix) = (
                a.session.dir.clone(),
                a.session.meta.clone(),
                a.context_prefix(),
            );
            browser.page =
                tokio::task::spawn_blocking(move || transcript::context(&dir, &m, prefix))
                    .await??;
            browser.selected = browser
                .selected
                .min(browser.page.rows.len().saturating_sub(1));
            loop {
                term.draw(|f| {
                    let size = f.area();
                    *f.buffer_mut() = browser.draw((size.width, size.height), self.theme.palette());
                })?;
                let Some(event) = super::next_event(keys).await else {
                    return Ok(true);
                };
                match browser.input(event?) {
                    Some(Intent::Chat) => return Ok(false),
                    Some(Intent::Refresh) => break,
                    Some(Intent::Send(Command::Delete(i, revision))) => {
                        browser.notice = match a.session.remove_context_item(i, revision).await {
                            Ok(()) => "Saved transcript.json · chat history unchanged".into(),
                            Err(e) => clean(&format!("{e:#}")),
                        };
                        break;
                    }
                    _ => (),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freehands::session::{Mode, Session};
    #[cfg(feature = "gui")]
    #[test]
    fn outbox_is_a_live_read_only_projection_even_with_ocaml_enabled() {
        use freehands::peer::{Peer, PeerView};
        let mut feed = PeerView {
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
        assert_eq!(&*browser.page.rows[0].body, "**Current plan**");
        browser.input(Event::Key(Key::Down.into()));
        feed.peers[0].markdown = "Updated".into();
        browser.load(PathBuf::new(), None, String::new(), Some(&feed));
        assert_eq!(&*browser.page.rows[browser.selected].body, "Updated");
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
    #[cfg(feature = "gui")]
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
