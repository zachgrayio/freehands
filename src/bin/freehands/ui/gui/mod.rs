//! One window owns independent chat workers. Only the selected worker receives
//! input and paints the surface. Background workers retain just their last frame.
mod catalog;
mod panel;
mod sessions;
mod surface;

use super::{
    clean,
    inspector::{Command, Drafts, Inspector, Runtimes},
    shared::theme::Theme,
};
use anyhow::{Context, Result};
use clap::ValueEnum;
use crossterm::event::Event;
use freehands::{auth::Settings, peer::PeerView, session::Meta};
use freehands_gui::{Action, AgentState, Display, Tab, WindowInput};
use freehands_gui::{GridFrame, GridSize};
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

use freehands::workspace::{Deletion, worktree::Cleanup};
use freehands_gui::CleanupKind;

enum Preview {
    Worktree(Box<Cleanup>),
    Workspace(Box<Deletion>, CleanupKind),
}

impl Preview {
    fn details(&self) -> (String, CleanupKind) {
        match self {
            Self::Worktree(plan) => (
                plan.summary(),
                if plan.can_remove() {
                    CleanupKind::RemoveWorktree
                } else {
                    CleanupKind::KeepWorktree
                },
            ),
            Self::Workspace(plan, kind) => (plan.summary(), *kind),
        }
    }
}

struct PendingDeletion {
    plan: Box<Deletion>,
    waiting: HashSet<Id>,
}

enum Write {
    Done,
    Theme(Theme),
    Offer(Preview),
}

type Frame = Option<Arc<GridFrame>>;
type PeerFeed = Option<watch::Receiver<PeerView>>;
enum Update {
    Opening(Box<Meta>),
    Session(Box<Meta>, PeerFeed, String, Runtimes, Option<Box<Drafts>>),
    Done(Tab, bool, Result<String>),
    RenameFailed(anyhow::Error),
    View(Tab, Option<freehands::shell::ToolMode>),
    Settings,
    Working(bool),
    Theme(Theme),
}

pub(super) enum Request {
    Inspector {
        session: String,
        target: Option<freehands::shell::NotebookView>,
        tab: Tab,
        command: Command,
    },
    Rename {
        session: String,
        title: String,
    },
}
// Latest Apply wins while the worker is busy. Never route a prepared list
// to a replacement session that happens to occupy the same window.
type AutoUpdate = Option<(String, freehands::agent::PreparedCodeMode)>;
pub(super) struct Panel {
    auto: watch::Receiver<AutoUpdate>,
    requests: mpsc::Receiver<Request>,
    cancel: CancellationToken,
    size: watch::Receiver<GridSize>,
    frame: watch::Sender<Frame>,
    updates: mpsc::Sender<(Id, Update)>,
    theme: watch::Receiver<Theme>,
}
struct Worker {
    auto: watch::Sender<AutoUpdate>,
    drafts: Drafts,
    evaluating: Option<freehands::shell::NotebookView>,
    runtimes: Runtimes,
    trash_on_exit: Option<String>,
    requests: mpsc::Sender<Request>,
    cancel: CancellationToken,
    prefix: String,
    keys: Option<mpsc::Sender<Event>>,
    frame: watch::Receiver<Frame>,
    session: Option<Box<Meta>>,
    opening: Option<String>,
    feed: PeerFeed,
    state: AgentState,
}
impl Worker {
    fn input(&self, event: Event) -> bool {
        let Some(keys) = &self.keys else { return true };
        if matches!(event, Event::Mouse(m) if matches!(m.kind, crossterm::event::MouseEventKind::Drag(_)))
            && keys.capacity() < 32
        {
            return true;
        }
        !matches!(
            keys.try_send(event),
            Err(mpsc::error::TrySendError::Full(_))
        )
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
    catalog: catalog::Catalog,
    inspector: Inspector,
    preferences: super::settings::Menu,
    settings_target: Option<(Id, String)>,
    display: Display<PeerView>,
    workers: HashMap<Id, Worker>,
    external: HashSet<String>,
    jobs: JoinSet<Result<()>>,
    writes: JoinSet<Result<Write>>,
    cleanup: Option<(String, Preview)>,
    deleting: Option<PendingDeletion>,
    selected: Option<Id>,
    theme: watch::Sender<Theme>,
    updates: mpsc::Sender<(Id, Update)>,
    settings: Settings,
    launch: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
    paused: bool,
    error: String,
}

impl Desktop {
    fn find(&self, session: &str) -> Option<Id> {
        self.workers.iter().find_map(|(&id, w)| {
            (w.opening.as_deref() == Some(session)
                || w.session.as_ref().is_some_and(|m| m.id == session))
            .then_some(id)
        })
    }
    fn active(&self) -> Option<&Worker> {
        self.selected.and_then(|id| self.workers.get(&id))
    }
    fn peers_changed(&mut self, mut live: HashSet<String>) -> bool {
        live.retain(|id| self.find(id).is_none());
        if self.external == live {
            return false;
        }
        self.external = live;
        true
    }

    async fn serve(
        &mut self,
        mut input: mpsc::Receiver<WindowInput>,
        mut updates: mpsc::Receiver<(Id, Update)>,
    ) -> Result<()> {
        if self.options.latest || self.options.resume.is_some() || self.options.worktree.is_some() {
            self.start(self.launch.clone(), self.options.clone(), None);
        }
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut notebook_tick = tokio::time::interval(std::time::Duration::from_millis(200));
        // The notebook timer is disabled off-tab. Don't replay missed paints.
        notebook_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut poll = tokio::time::interval(std::time::Duration::from_secs(5));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Peers only report live membership. A CLI or another window can save,
        // rename or trash sessions without changing that membership.
        let period = std::time::Duration::from_secs(10);
        let mut catalog_tick =
            tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        catalog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut size = self.display.dimensions();
        let mut peers = JoinSet::new();
        let mut scans = JoinSet::new();
        let mut actions = std::collections::VecDeque::new();
        let mut dirty = false;
        self.refresh(&mut scans);
        loop {
            let writable = self.writes.is_empty() && self.deleting.is_none();
            let watching = matches!(self.inspector.tab, Tab::Outbox | Tab::Processes);
            let selected = self.selected.and_then(|id| self.workers.get_mut(&id));
            tokio::select! {
                event = input.recv() => {
                    match event {
                        Some(WindowInput::Event(event)) => {
                            let before = self.selected;
                            if !self.route(event) { break; }
                            if self.selected == before { continue; }
                        }
                        Some(WindowInput::Overflow) => { self.paused = true; self.paint(); continue; }
                        Some(WindowInput::Closed) | None => break,
                    }
                }
                Ok(()) = size.changed() => {
                    let (w,h) = size.borrow_and_update().cells;
                    self.route(Event::Resize(w,h));
                    continue;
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
                applied = self.preferences.changed() => {
                    if let Some(applied) = applied {
                        self.theme.send_replace(applied.theme);
                        if let Some(providers) = applied.providers
                            && let Some((id, session)) = self.settings_target.take()
                            && let Some(worker) = self.workers.get(&id)
                        {
                            worker.auto.send_replace(Some((session, providers)));
                        }
                    }
                }
                () = self.inspector.loaded() => { self.paint(); continue; }
                _ = poll.tick(), if peers.is_empty() => {
                    let home = self.settings.home.clone();
                    peers.spawn_blocking(move || freehands::peer::live_sessions(&home));
                    continue;
                }
                Some(done) = peers.join_next() => {
                    let Ok(Ok(live)) = done else { continue };
                    if !self.peers_changed(live) { continue; }
                }
                _ = catalog_tick.tick(), if scans.is_empty() => {
                    self.scan(&mut scans);
                    continue;
                }
                Some(done) = scans.join_next() => {
                    match done.map_err(anyhow::Error::from).and_then(|r| r) {
                        Ok(catalog) => {
                            self.catalog = catalog;
                            self.apply_catalog();
                        }
                        Err(e) => {
                            self.error = clean(&format!("Cannot refresh workspaces: {e:#}"));
                            self.paint();
                        }
                    }
                    if std::mem::take(&mut dirty) { self.scan(&mut scans); }
                    continue;
                }
                // Keep menu operations ordered (e.g. rename then resume), but
                // service input, worker updates and window close during disk I/O.
                Some(done) = self.writes.join_next() => {
                    match done.map_err(anyhow::Error::from).and_then(|r| r) {
                        Ok(Write::Theme(theme)) => { self.theme.send_replace(theme); }
                        Ok(Write::Done) => {}
                        Ok(Write::Offer(preview)) => {
                            let id = uuid::Uuid::new_v4().to_string();
                            let (message,kind)=preview.details();
                            self.display.offer_cleanup(id.clone(),clean(&message),kind);
                            self.cleanup = Some((id, preview));
                        }
                        Err(e) => self.error = clean(&format!("{e:#}")),
                    }
                }
                action = async {
                    if writable && let Some(next)=actions.pop_front() {return next;}
                    self.display.action().await
                } => {
                    if self.preferences.active() {continue;}
                    if let Action::View(tab) = action {
                        self.view(tab);
                        self.paint();
                        continue;
                    }
                    if !writable {
                        if actions.len() >= 128 {self.error="Menu queue full; retry after saving".into();self.paint();}
                        else {actions.push_back(action);}
                        continue;
                    }
                    if let Err(e) = self.action(action) {
                        self.error = clean(&format!("{e:#}"));
                    }
                }
                Some((id, update)) = updates.recv() => {
                    self.update(id, update);
                    // Keep a busy producer from starving input or cancellation.
                    for _ in 1..128 {
                        let Ok((id, update)) = updates.try_recv() else { break };
                        self.update(id, update);
                    }
                }
                Some(done) = self.jobs.join_next_with_id() => {
                    let (id, result) = match done {
                        Ok(pair) => pair,
                        Err(e) => (e.id(), Err(e.into())),
                    };
                    if let Err(e) = self.finished(id, result) { self.error = clean(&format!("{e:#}")); }
                }
                () = async {
                    if let Some(worker) = selected && worker.frame.changed().await.is_ok() { return; }
                    std::future::pending().await
                } => {
                    if self.inspector.tab == Tab::Chat { self.paint(); }
                    continue;
                }
            }
            dirty = !scans.is_empty();
            self.refresh(&mut scans);
        }
        Ok(())
    }
}

pub(super) fn start(
    settings: Settings,
    cwd: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
) -> Result<()> {
    let runtime = tokio::runtime::Handle::current();
    freehands_gui::run(super::host::roster, move |display, input| {
        runtime.block_on(run(settings, cwd, options, model, effort, display, input))?;
        Ok(())
    })
}

async fn run(
    settings: Settings,
    launch: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
    display: Display<PeerView>,
    input: mpsc::Receiver<WindowInput>,
) -> Result<()> {
    let home = settings.home.clone();
    let theme = tokio::task::spawn_blocking(move || freehands::config(&home)).await??["theme"]
        .as_str()
        .and_then(|s| Theme::from_str(s, true).ok())
        .unwrap_or_default();
    let (updates, rx) = mpsc::channel(128);
    let mut desk = Desktop {
        catalog: catalog::Catalog::default(),
        inspector: Inspector::default(),
        preferences: Default::default(),
        settings_target: None,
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
        writes: JoinSet::new(),
        cleanup: None,
        deleting: None,
        selected: None,
        paused: false,
        error: String::new(),
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            // serve owns the receiver: dropping it releases blocked producers before join.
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
            // A joined worker can enqueue a final trash operation.
            while let Some(write) = desk.writes.join_next().await {
                outcome = outcome.and(
                    write
                        .context("Desktop write failed")
                        .and_then(|r| r.map(drop)),
                );
            }
            outcome
        })
        .await
}
