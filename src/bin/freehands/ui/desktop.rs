//! One window owns independent TUI workers. Only the selected worker receives
//! input and paints the surface. Background workers retain just their last frame.
use super::inspector::{Command, Inspector, Intent};
use super::{EventStream, Terminal, Theme, host, startup};
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use crossterm::event::{Event, KeyCode, KeyModifiers};
use freehands::{agent::Agent, auth::Settings, peer::PeerView, session::Meta};
use freehands_gui::Tab;
use freehands_gui::{Action, AgentState, Display};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Stylize,
    widgets::{Paragraph, Widget, Wrap},
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use tokio::{
    sync::{mpsc, watch},
    task::{Id, JoinSet},
};
use tokio_util::sync::CancellationToken;

type Frame = Option<Arc<Buffer>>;
type Feed = Option<watch::Receiver<PeerView>>;
enum Update {
    Session(Box<Meta>, Feed, String, freehands::shell::NotebookView),
    Done(Tab, bool, Result<String>),
    RenameFailed(anyhow::Error),
    View(Tab),
    Working(bool),
    Theme(Theme),
}

pub(super) enum Request {
    Inspector {
        session: String,
        tab: Tab,
        command: Command,
    },
    Rename {
        session: String,
        title: String,
    },
}
pub(super) struct Panel {
    requests: mpsc::Receiver<Request>,
    cancel: CancellationToken,
    size: watch::Receiver<(u16, u16)>,
    frame: watch::Sender<Frame>,
    updates: mpsc::UnboundedSender<(Id, Update)>,
    theme: watch::Receiver<Theme>,
}
impl Panel {
    pub fn size(&self) -> (u16, u16) {
        *self.size.borrow()
    }
    pub fn present(&self, buffer: Buffer) {
        self.frame.send_replace(Some(Arc::new(buffer)));
    }
    fn send(&self, update: Update) {
        let _ = self.updates.send((tokio::task::id(), update));
    }
    pub fn listen(&self, agent: &Agent) {
        self.send(Update::Session(
            Box::new(agent.session.meta.clone()),
            agent.peer_view(),
            agent.context_prefix(),
            agent.notebook_view(),
        ));
    }
    pub fn show(&self, tab: Tab) {
        self.send(Update::View(tab));
    }
    pub fn working(&self, busy: bool) {
        self.send(Update::Working(busy));
    }
    pub fn set_theme(&self, theme: Theme) {
        self.send(Update::Theme(theme));
    }
    pub fn pending_theme(&mut self) -> Option<Theme> {
        self.theme
            .has_changed()
            .unwrap_or(false)
            .then(|| *self.theme.borrow_and_update())
    }
    pub async fn idle_signal(&mut self) -> host::Signal {
        tokio::select! {
            Ok(())=self.theme.changed()=>host::Signal::Theme(*self.theme.borrow_and_update()),
            Some(r)=self.requests.recv()=>host::Signal::Request(r),
            else=>std::future::pending().await,
        }
    }
    pub async fn handle(&self, r: Request, a: &mut Agent, feed: &mut super::Feed) {
        let check = |session: &str| -> Result<()> {
            ensure!(
                session == a.session.meta.id && !self.cancel.is_cancelled(),
                "Session changed"
            );
            Ok(())
        };
        let (tab, command, checked) = match r {
            Request::Rename { session, title } => {
                match check(&session).and_then(|()| a.session.rename(&title)) {
                    Ok(()) => self.listen(a),
                    Err(e) => self.send(Update::RenameFailed(e)),
                }
                return;
            }
            Request::Inspector {
                session,
                tab,
                command,
            } => (tab, command, check(&session)),
        };
        self.working(true);
        let eval = matches!(command, Command::Eval(_));
        let result = async {
            checked?;
            command.run(a, feed, self.cancel.clone()).await
        }
        .await;
        self.send(Update::Done(tab, eval, result));
        self.working(false);
    }
}

struct Worker {
    draft: ratatui_textarea::TextArea<'static>,
    evaluating: bool,
    notebook: freehands::shell::NotebookView,
    trash_on_exit: Option<String>,
    requests: mpsc::Sender<Request>,
    cancel: CancellationToken,
    prefix: String,
    keys: Option<mpsc::UnboundedSender<Event>>,
    frame: watch::Receiver<Frame>,
    session: Option<Box<Meta>>,
    opening: Option<String>,
    feed: Feed,
    state: AgentState,
}
impl Worker {
    fn input(&self, event: Event) {
        if let Some(keys) = &self.keys {
            let _ = keys.send(event);
        }
    }
    fn stop(&mut self) {
        // EOF follows the same graceful path as window close: cancel and join
        // the current turn, then give up the session lock and peer lease.
        self.state = AgentState::Stopping;
        self.cancel.cancel();
        self.keys.take();
    }
}

struct Desktop {
    inspector: Inspector,
    display: Display<PeerView>,
    workers: HashMap<Id, Worker>,
    external: HashSet<String>,
    jobs: JoinSet<Result<()>>,
    selected: Option<Id>,
    theme: watch::Sender<Theme>,
    updates: mpsc::UnboundedSender<(Id, Update)>,
    settings: Settings,
    launch: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
    error: String,
}

impl Desktop {
    fn find(&self, session: &str) -> Option<Id> {
        self.workers.iter().find_map(|(&id, w)| {
            w.session
                .as_ref()
                .is_some_and(|m| m.id == session)
                .then_some(id)
        })
    }
    fn active(&self) -> Option<&Worker> {
        self.selected.and_then(|id| self.workers.get(&id))
    }
    fn start(&mut self, mut cwd: PathBuf, options: crate::Options, branch: Option<String>) {
        let (keys, mut input) = mpsc::unbounded_channel();
        let (frame, frames) = watch::channel(None);
        let (requests, commands) = mpsc::channel(1);
        let cancel = CancellationToken::new();
        let panel = Panel {
            requests: commands,
            cancel: cancel.clone(),
            frame,
            size: self.display.dimensions(),
            updates: self.updates.clone(),
            theme: self.theme.subscribe(),
        };
        let (settings, model, effort) = (
            self.settings.clone(),
            self.model.clone(),
            self.effort.clone(),
        );
        let opening = options.resume.clone().flatten();
        let job = self.jobs.spawn_local(async move {
            ensure!(
                options.resume.is_some() || (cwd.is_absolute() && cwd.is_dir()),
                "Workspace is unavailable: {}",
                cwd.display()
            );
            if let Some(name) = branch {
                cwd = freehands::workspace::worktree::add(
                    &settings.home,
                    &cwd,
                    (!name.is_empty()).then_some(name.as_str()),
                    None,
                )
                .await?;
            }
            let events = EventStream::new(futures_util::stream::poll_fn(move |cx| {
                input.poll_recv(cx).map(|e| e.map(Ok))
            }));
            let term = Terminal::Native {
                panel,
                terminal: None,
            };
            let target = options
                .resume
                .as_ref()
                .and_then(Option::as_deref)
                .map(|id| format!("session {}", id.chars().take(8).collect::<String>()))
                .unwrap_or_else(|| cwd.display().to_string());
            startup::drive(settings, cwd, options, model, effort, term, events)
                .await
                .with_context(|| format!("Cannot open {target}"))?;
            Ok(())
        });
        let id = job.id();
        self.workers.insert(
            id,
            Worker {
                draft: Default::default(),
                evaluating: false,
                notebook: Default::default(),
                trash_on_exit: None,
                requests,
                cancel,
                prefix: String::new(),
                keys: Some(keys),
                frame: frames,
                session: None,
                opening,
                feed: None,
                state: AgentState::Idle,
            },
        );
        self.selected = Some(id);
    }
    fn action(&mut self, action: Action) -> Result<()> {
        self.error.clear();
        let mut options = self.options.clone();
        options.latest = false;
        options.resume = None;
        options.worktree = None;
        if matches!(
            action,
            Action::Resume(_) | Action::NewIn(_) | Action::Worktree(..)
        ) {
            self.view(Tab::Chat);
        }
        match action {
            Action::View(tab) => self.view(tab),
            Action::Resume(session) => {
                if let Some(id) = self.find(&session) {
                    self.selected = Some(id);
                    let (w, h) = self.display.size();
                    self.workers[&id].input(Event::Resize(w, h));
                } else {
                    options.resume = Some(Some(session));
                    self.start(self.launch.clone(), options, None);
                }
            }
            Action::NewIn(path) => self.start(path, options, None),
            Action::Worktree(path, branch) => {
                options.worktree = Some(Some(branch.clone()));
                self.start(path, options, Some(branch));
            }
            Action::Stop(session) => {
                if let Some(id) = self.find(&session)
                    && let Some(worker) = self.workers.get_mut(&id)
                {
                    worker.stop();
                }
            }
            Action::Rename(session, title) => {
                if let Some(id) = self.find(&session) {
                    // The worker owns the session lock. If busy it will rename when idle.
                    self.workers[&id]
                        .requests
                        .try_send(Request::Rename { session, title })
                        .map_err(|_| anyhow::anyhow!("Session busy; retry rename when idle"))?;
                } else {
                    freehands::session::rename(&self.settings.home, &session, &title)
                        .context("Cannot rename session")?;
                }
            }
            Action::Delete(session) => {
                ensure!(
                    !self.external.contains(&session),
                    "End the session in its other window first"
                );
                if let Some(id) = self.find(&session) {
                    let worker = self.workers.get_mut(&id).context("Session closed")?;
                    worker.trash_on_exit = Some(session);
                    worker.stop();
                } else {
                    freehands::session::trash(&self.settings.home, &session)
                        .context("Cannot delete session")?;
                }
            }
            Action::Theme(name) => {
                let theme = Theme::from_str(name, true).map_err(anyhow::Error::msg)?;
                freehands::configure(&self.settings.home, |v| {
                    v["theme"] = serde_json::json!(name)
                })?;
                self.theme.send_replace(theme);
            }
        }
        Ok(())
    }
    // The worker owns the session lock until its task has joined. Never trash
    // a replacement session if the worker switched while the menu was open.
    fn finished(&mut self, id: Id, result: Result<()>) -> Result<()> {
        let worker = self.workers.remove(&id);
        if self.selected == Some(id) {
            self.selected = None;
            if self.inspector.tab != Tab::Processes {
                self.view(Tab::Chat);
            }
        }
        result?;
        if let Some(session) = worker.and_then(|w| w.trash_on_exit) {
            freehands::session::trash(&self.settings.home, &session)
                .context("Cannot delete session")?;
        }
        Ok(())
    }
    fn update(&mut self, id: Id, update: Update) {
        let Some(worker) = self.workers.get_mut(&id) else {
            return;
        };
        match update {
            Update::View(tab) if self.selected == Some(id) => self.view(tab),
            Update::RenameFailed(e) => {
                self.error = super::clean(&format!("Cannot rename session: {e:#}"))
            }
            Update::Done(tab, eval, result) => {
                if tab == Tab::Notebook {
                    worker.evaluating = false;
                    if eval && result.is_ok() {
                        worker.draft = Default::default();
                    }
                }
                if self.selected == Some(id) && self.inspector.tab == tab {
                    self.inspector.complete(result, eval);
                    self.reload();
                }
            }
            Update::Session(meta, feed, prefix, notebook) => {
                worker.notebook = notebook;
                let switched = worker
                    .session
                    .as_ref()
                    .is_some_and(|prev| prev.id != meta.id);
                if switched {
                    worker.draft = Default::default();
                    worker.evaluating = false;
                    if self.selected == Some(id) && self.inspector.tab == Tab::Notebook {
                        self.inspector.leave_notebook();
                    }
                }
                worker.prefix = prefix;
                self.external.remove(&meta.id);
                worker.opening = None;
                worker.session = Some(meta);
                worker.feed = feed;
                if self.selected == Some(id) && self.inspector.tab != Tab::Processes {
                    if switched {
                        self.view(Tab::Chat);
                    } else {
                        self.reload();
                    }
                }
            }
            Update::Working(working) if worker.keys.is_some() => {
                worker.state = if working {
                    AgentState::Working
                } else {
                    AgentState::Idle
                };
            }
            Update::Theme(theme) => {
                self.theme.send_replace(theme);
            }
            _ => {}
        }
    }
    async fn refresh(&mut self) -> Result<()> {
        let active = self.active();
        let meta = active.and_then(|w| w.session.as_deref()).cloned();
        let folder = meta
            .as_ref()
            .map(|m| m.cwd.display().to_string())
            .unwrap_or_default();
        self.display
            .listen(folder, active.and_then(|w| w.feed.clone()));
        let live = self
            .external
            .iter()
            .map(|id| (id.clone(), AgentState::Elsewhere))
            .chain(
                self.workers
                    .values()
                    .filter_map(|w| Some((w.session.as_ref()?.id.clone(), w.state))),
            )
            .collect();
        let home = self.settings.home.clone();
        let launch = self.launch.clone();
        let ready = active.is_none() || meta.is_some();
        let (mut groups, heading) =
            tokio::task::spawn_blocking(move || host::catalog(&home, launch, meta, &live))
                .await??;
        // A saved session is selected even while the worker is replaying its history.
        if let Some(opening) = active.and_then(|w| w.opening.as_ref()) {
            for row in groups.iter_mut().flat_map(|g| &mut g.sessions) {
                row.active = row.id == *opening;
                if row.active {
                    row.state = AgentState::Starting;
                }
            }
        }
        let heading =
            if !self.error.is_empty() && (heading.is_some() || self.inspector.tab != Tab::Chat) {
                Some(self.error.clone())
            } else {
                heading
            };
        self.display.workspaces(groups, heading);
        self.display.status(self.theme.borrow().name(), ready);
        self.paint();
        Ok(())
    }
    fn view(&mut self, tab: Tab) {
        if self.inspector.tab == tab {
            return;
        }
        let worker = self.selected.and_then(|id| self.workers.get_mut(&id));
        let draft = (self.inspector.tab == Tab::Notebook).then(|| self.inspector.leave_notebook());
        self.inspector
            .open(tab, self.settings.tool == freehands::shell::ToolMode::Ocaml);
        if let Some(w) = worker {
            if let Some(draft) = draft {
                w.draft = draft;
            }
            if tab == Tab::Notebook {
                self.inspector
                    .enter_notebook(std::mem::take(&mut w.draft), w.evaluating);
            }
        }
        self.display.tab(tab);
        self.reload();
    }
    fn reload(&mut self) {
        if self.inspector.tab == Tab::Chat {
            return;
        }
        let worker = self.selected.and_then(|id| self.workers.get(&id));
        let meta = worker.and_then(|w| w.session.as_deref()).cloned();
        let prefix = worker.map(|w| w.prefix.clone()).unwrap_or_default();
        let peers = worker
            .and_then(|w| w.feed.as_ref())
            .map(|rx| rx.borrow().clone());
        if let Some(worker) = worker
            && self.inspector.tab == Tab::Notebook
        {
            self.inspector.attach(worker.notebook.clone());
        }
        self.inspector
            .load(self.settings.home.clone(), meta, prefix, peers.as_ref());
    }
    fn inspect(&mut self, intent: Intent) -> Result<()> {
        match intent {
            Intent::Refresh => self.reload(),
            Intent::Chat => self.view(Tab::Chat),
            Intent::Resume(id) => self.action(Action::Resume(id))?,
            Intent::Send(command) => {
                let worker = self.active().context("Select an agent")?;
                ensure!(
                    worker.state == AgentState::Idle,
                    "Wait for this agent to become idle"
                );
                let session = worker
                    .session
                    .as_ref()
                    .context("Agent is starting")?
                    .id
                    .clone();
                let jump = matches!(command, Command::Jump(_));
                worker
                    .requests
                    .try_send(Request::Inspector {
                        session,
                        tab: self.inspector.tab,
                        command,
                    })
                    .map_err(|_| anyhow::anyhow!("Agent busy"))?;
                if self.inspector.tab == Tab::Notebook
                    && let Some(w) = self.selected.and_then(|id| self.workers.get_mut(&id))
                {
                    w.evaluating = true;
                }
                self.inspector.pending = true;
                if jump {
                    self.view(Tab::Chat);
                }
            }
        }
        Ok(())
    }
    fn paint(&mut self) {
        if self.inspector.tab != Tab::Chat {
            let buf = self
                .inspector
                .draw(self.display.size(), self.theme.borrow().palette());
            self.display.present(Arc::new(buf));
            return;
        }
        if let Some(worker) = self.active()
            && let Some(frame) = worker.frame.borrow().clone()
        {
            self.display.present(frame);
            return;
        }
        let (w, h) = self.display.size();
        let mut buffer = Buffer::empty(Rect::new(0, 0, w, h));
        let p = self.theme.borrow().palette();
        let prompt = if self.active().is_some() {
            "Opening workspace…"
        } else {
            "Choose a workspace\n\n    Start a new session or select a saved session."
        };
        let message = if self.error.is_empty() {
            prompt.to_string()
        } else {
            format!(
                "{}\n\n    Select another session or click the session to retry.\n    If it is in use, stop it in the window that owns it first.",
                self.error
            )
        };
        Paragraph::new(format!("\n\n    {message}"))
            .bg(p.base)
            .fg(if self.error.is_empty() {
                p.text
            } else {
                p.warn
            })
            .wrap(Wrap { trim: false })
            .render(buffer.area, &mut buffer);
        self.display.present(Arc::new(buffer));
    }
    fn route(&mut self, event: Event) -> bool {
        if self.inspector.tab != Tab::Chat {
            if matches!(event, Event::Resize(..))
                && let Some(worker) = self.active()
            {
                worker.input(event.clone());
            }
            if let Some(intent) = self.inspector.input(event)
                && let Err(e) = self.inspect(intent)
            {
                self.inspector.notice = super::clean(&format!("{e:#}"));
            }
            self.paint();
            return true;
        }
        if let Some(worker) = self.active() {
            worker.input(event);
        } else if self.workers.is_empty()
            && matches!(event, Event::Key(k) if k.code == KeyCode::Esc
                || (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c'|'q'))))
        {
            return false;
        } else if matches!(event, Event::Resize(..)) {
            self.paint();
        }
        true
    }

    async fn peers_changed(&mut self) -> bool {
        let home = self.settings.home.clone();
        let Ok(Ok(mut live)) =
            tokio::task::spawn_blocking(move || freehands::peer::live_sessions(&home)).await
        else {
            return false;
        };
        live.retain(|id| self.find(id).is_none());
        if self.external == live {
            return false;
        }
        self.external = live;
        true
    }

    async fn serve(
        &mut self,
        mut input: mpsc::UnboundedReceiver<Option<Event>>,
        mut updates: mpsc::UnboundedReceiver<(Id, Update)>,
    ) -> Result<()> {
        if self.options.latest || self.options.resume.is_some() || self.options.worktree.is_some() {
            self.start(self.launch.clone(), self.options.clone(), None);
        }
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut notebook_tick = tokio::time::interval(std::time::Duration::from_millis(200));
        let mut poll = tokio::time::interval(std::time::Duration::from_secs(5));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        self.refresh().await?;
        loop {
            let watching = matches!(self.inspector.tab, Tab::Outbox | Tab::Processes);
            let selected = self.selected.and_then(|id| self.workers.get_mut(&id));
            tokio::select! {
                event = input.recv() => {
                    let Some(Some(event)) = event else { break };
                    let before = self.selected;
                    if !self.route(event) { break; }
                    if self.selected == before { continue; }
                }
                _ = notebook_tick.tick(), if self.inspector.tab == Tab::Notebook && selected.as_ref().is_some_and(|w| w.state == AgentState::Working) => {
                    self.paint();
                    continue;
                }
                _ = tick.tick(), if watching => {
                    self.reload();
                    self.paint();
                    continue;
                }
                () = self.inspector.loaded() => { self.paint(); continue; }
                _ = poll.tick() => {
                    if !self.peers_changed().await { continue; }
                }
                action = self.display.action() => {
                    if let Action::View(tab) = action {
                        self.view(tab);
                        self.paint();
                        continue;
                    }
                    if let Err(e) = self.action(action) {
                        self.error = super::clean(&format!("{e:#}"));
                    }
                }
                Some((id, update)) = updates.recv() => {
                    self.update(id, update);
                    while let Ok((id, update)) = updates.try_recv() {
                        self.update(id, update);
                    }
                }
                Some(done) = self.jobs.join_next_with_id() => {
                    let (id, result) = match done {
                        Ok(pair) => pair,
                        Err(e) => (e.id(), Err(e.into())),
                    };
                    if let Err(e) = self.finished(id, result) { self.error = super::clean(&format!("{e:#}")); }
                }
                () = async {
                    if let Some(worker) = selected && worker.frame.changed().await.is_ok() { return; }
                    std::future::pending().await
                } => {
                    if self.inspector.tab == Tab::Chat { self.paint(); }
                    continue;
                }
            }
            // A transient catalog read failure must not cancel unrelated agents.
            if let Err(e) = self.refresh().await {
                self.error = super::clean(&format!("Cannot refresh workspaces: {e:#}"));
                self.display.status(self.theme.borrow().name(), true);
                self.paint();
            }
        }
        Ok(())
    }
}

pub(super) async fn run(
    settings: Settings,
    launch: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
    display: Display<PeerView>,
    input: mpsc::UnboundedReceiver<Option<Event>>,
) -> Result<()> {
    let theme = freehands::config(&settings.home)?["theme"]
        .as_str()
        .and_then(|s| Theme::from_str(s, true).ok())
        .unwrap_or_default();
    let (updates, rx) = mpsc::unbounded_channel();
    let mut desk = Desktop {
        inspector: Inspector::default(),
        display,
        settings,
        launch,
        options,
        model,
        effort,
        theme: watch::channel(theme).0,
        updates,
        workers: HashMap::new(),
        external: HashSet::new(),
        jobs: JoinSet::new(),
        selected: None,
        error: String::new(),
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            let result = desk.serve(input, rx).await;
            for worker in desk.workers.values_mut() {
                worker.stop();
            }
            let mut outcome = result;
            while let Some(job) = desk.jobs.join_next_with_id().await {
                outcome = outcome.and(
                    job.context("Agent worker failed")
                        .and_then(|(id, result)| desk.finished(id, result)),
                );
            }
            outcome
        })
        .await
}

#[test]
fn busy_frames_follow_desktop_theme_without_waiting_for_idle() -> Result<()> {
    let (theme, changes) = watch::channel(Theme::Phosphor);
    let (frame, frames) = watch::channel(None);
    let panel = Panel {
        requests: mpsc::channel(1).1,
        cancel: CancellationToken::new(),
        size: watch::channel((80, 32)).1,
        frame,
        updates: mpsc::unbounded_channel().0,
        theme: changes,
    };
    let mut term = Terminal::Native {
        panel,
        terminal: None,
    };
    let mut ui = super::Ui::default();
    let (control, _events) = freehands::agent::Control::new();
    let start = std::time::Instant::now();
    for next in [
        Theme::Midnight,
        Theme::Dracula,
        Theme::Light,
        Theme::Phosphor,
    ] {
        theme.send_replace(next);
        ui.draw(&mut term, Some((&control, start)))?;
        assert_eq!(
            frames.borrow().as_ref().expect("desktop frame")[(0, 0)].bg,
            next.palette().base
        );
    }
    Ok(())
}
