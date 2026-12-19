//! One window owns independent chat workers. Only the selected worker receives
//! input and paints the surface. Background workers retain just their last frame.
mod catalog;
mod panel;
mod sessions;
mod surface;

use super::{
    clean,
    inspector::{Command, Inspector},
    shared::theme::Theme,
};
use anyhow::{Context, Result};
use clap::ValueEnum;
use crossterm::event::Event;
use freehands::{auth::Settings, peer::PeerView, session::Meta};
use freehands_gui::{Action, AgentState, Display, Tab};
use ratatui::buffer::Buffer;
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
type PeerFeed = Option<watch::Receiver<PeerView>>;
enum Update {
    Session(Box<Meta>, PeerFeed, String, freehands::shell::NotebookView),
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
    feed: PeerFeed,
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
                        self.error = clean(&format!("{e:#}"));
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
            // A transient catalog read failure must not cancel unrelated agents.
            if let Err(e) = self.refresh().await {
                self.error = clean(&format!("Cannot refresh workspaces: {e:#}"));
                self.display.status(self.theme.borrow().name(), true);
                self.paint();
            }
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
