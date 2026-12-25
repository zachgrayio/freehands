//! Start and retire workers, route sidebar actions and apply worker updates.
use super::{
    Cleanup, CleanupKind, Deletion, Desktop, Panel, PendingDeletion, Preview, Request, Update,
    Worker, Write,
};
use crate::ui::{chat, clean, events::EventStream, host::Terminal, shared::theme::Theme};
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use crossterm::event::Event;
use freehands_gui::{Action, AgentState, Tab};
use std::path::PathBuf;
use tokio::{
    sync::{mpsc, watch},
    task::Id,
};
use tokio_util::sync::CancellationToken;

impl Desktop {
    pub(super) fn start(
        &mut self,
        mut cwd: PathBuf,
        options: crate::Options,
        branch: Option<String>,
    ) {
        let (keys, mut input) = mpsc::channel(512);
        let (frame, frames) = watch::channel(None);
        let (requests, commands) = mpsc::channel(1);
        let cancel = CancellationToken::new();
        let (auto, changes) = watch::channel(None);
        let panel = Panel {
            auto: changes,
            requests: commands,
            cancel: cancel.clone(),
            frame,
            size: self.display.dimensions(),
            updates: self.updates.clone(),
            appearance: self.appearance.subscribe(),
        };
        let (settings, model, effort) = (
            self.settings.clone(),
            self.model.clone(),
            self.effort.clone(),
        );
        let opening = options.resume.clone().flatten().filter(|_| !options.fork);
        let job = self.jobs.spawn_local(async move {
            ensure!(
                options.resume.is_some()
                    || (cwd.is_absolute()
                        && tokio::fs::metadata(&cwd).await.is_ok_and(|m| m.is_dir())),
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
            let events = EventStream::native(futures_util::stream::poll_fn(move |cx| {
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
            chat::drive(settings, cwd, options, model, effort, term, events)
                .await
                .with_context(|| format!("Cannot open {target}"))?;
            Ok(())
        });
        let id = job.id();
        self.workers.insert(
            id,
            Worker {
                auto,
                drafts: Default::default(),
                evaluating: None,
                runtimes: Default::default(),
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
    fn open_settings(&mut self) {
        if self.preferences.active() {
            return;
        }
        self.settings_target = self.selected.and_then(|id| {
            let worker = self.workers.get(&id)?;
            if worker.runtimes.views.is_empty() {
                return None;
            }
            Some((id, worker.session.as_ref()?.id.clone()))
        });
        let scope = crate::ui::settings::Scope::for_session(
            self.settings_target.is_some(),
            self.settings.auto_providers_override.is_some(),
        );
        self.preferences.open(&self.settings.home, scope);
    }
    pub(super) fn action(&mut self, action: Action) -> Result<()> {
        self.error.clear();
        let mut options = self.options.clone();
        options.latest = false;
        options.resume = None;
        options.fork = false;
        options.initial_prompt = None;
        options.worktree = None;
        if matches!(
            action,
            Action::Resume(_) | Action::Fork(_) | Action::NewIn(_) | Action::Worktree(..)
        ) {
            self.view(Tab::Chat);
        }
        match action {
            Action::Settings => self.open_settings(),
            Action::View(tab) => self.view(tab),
            Action::Fork(session) => {
                options.fork = true;
                options.resume = Some(Some(session));
                self.start(self.launch.clone(), options, None);
            }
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
                    let home = self.settings.home.clone();
                    self.writes.spawn_blocking(move || {
                        freehands::session::rename(&home, &session, &title)
                            .context("Cannot rename session")?;
                        Ok(Write::Done)
                    });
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
                    self.trash(session);
                }
            }
            Action::InspectWorktree(path) => {
                let home = self.settings.home.clone();
                let launch = self.launch.clone();
                self.writes.spawn_blocking(move || {
                    let preview = Cleanup::inspect(&home, &path)?
                        .context("Worktree unavailable or still has saved sessions")?;
                    ensure!(
                        preview.root() == path && !launch.starts_with(preview.root()),
                        "Cannot remove this workspace"
                    );
                    Ok(Write::Offer(Preview::Worktree(Box::new(preview))))
                });
            }
            Action::InspectSessions(path) => {
                self.inspect_workspace(path, CleanupKind::DeleteSessions)
            }
            Action::InspectFolder(path) => self.inspect_workspace(path, CleanupKind::DeleteFolder),
            Action::CancelCleanup(id) => {
                self.cleanup.take_if(|(key, _)| *key == id);
            }
            Action::ConfirmCleanup(id) => {
                let (_, preview) = self
                    .cleanup
                    .take_if(|(key, _)| *key == id)
                    .context("Confirmation expired. Select the workspace again.")?;
                match preview {
                    Preview::Worktree(preview) => {
                        ensure!(
                            !self.workers.values().any(|w| w
                                .session
                                .as_ref()
                                .is_some_and(|m| m.cwd.starts_with(preview.root()))),
                            "Worktree in use"
                        );
                        let home = self.settings.home.clone();
                        self.writes.spawn_local(async move {
                            preview.remove(&home).await?;
                            Ok(Write::Done)
                        });
                    }
                    Preview::Workspace(plan, _) => self.delete_workspace(plan)?,
                }
            }
            Action::Theme(name) => {
                let theme = Theme::from_str(name, true).map_err(anyhow::Error::msg)?;
                let home = self.settings.home.clone();
                self.writes.spawn_blocking(move || {
                    freehands::configure(&home, |v| v["theme"] = serde_json::json!(name))?;
                    Ok(Write::Theme(theme))
                });
            }
        }
        Ok(())
    }
    fn inspect_workspace(&mut self, path: PathBuf, kind: CleanupKind) {
        let home = self.settings.home.clone();
        let launch = self.launch.clone();
        let running: Vec<_> = self
            .workers
            .values()
            .filter_map(|w| w.session.as_ref())
            .map(|m| (m.id.clone(), m.cwd.clone()))
            .collect();
        self.writes.spawn_blocking(move || {
            let plan = Deletion::inspect(
                &home,
                &launch,
                path,
                kind == CleanupKind::DeleteFolder,
                running
                    .iter()
                    .map(|(id, path)| (id.as_str(), path.as_path())),
            )?;
            Ok(Write::Offer(Preview::Workspace(Box::new(plan), kind)))
        });
    }

    fn delete_workspace(&mut self, plan: Box<Deletion>) -> Result<()> {
        ensure!(self.deleting.is_none(), "Another deletion is pending");
        ensure!(
            !self.external.iter().any(|id| plan.contains(id)),
            "End sessions in other windows first"
        );
        let mut waiting = std::collections::HashSet::new();
        for (&id, worker) in &self.workers {
            let meta = worker
                .session
                .as_ref()
                .context("Wait for starting sessions before deleting")?;
            ensure!(
                plan.includes(&meta.cwd) == plan.contains(&meta.id),
                "Sessions changed; please confirm again"
            );
            if plan.contains(&meta.id) {
                waiting.insert(id);
            }
        }
        for id in &waiting {
            if let Some(worker) = self.workers.get_mut(id) {
                worker.stop();
            }
        }
        self.deleting = Some(PendingDeletion { plan, waiting });
        self.delete_when_closed();
        Ok(())
    }

    fn delete_when_closed(&mut self) {
        if let Some(pending) = self.deleting.take_if(|p| p.waiting.is_empty()) {
            let launch = self.launch.clone();
            self.writes.spawn_local(async move {
                pending.plan.execute(&launch).await?;
                Ok(Write::Done)
            });
        }
    }

    fn trash(&mut self, session: String) {
        let home = self.settings.home.clone();
        let launch = self.launch.clone();
        self.writes.spawn_blocking(move || {
            let folder = freehands::session::trash_with_folder(&home, &session)
                .context("Cannot delete session")?;
            if let Some(preview) = Cleanup::inspect(&home, &folder)
                .context("Session deleted; could not check worktree")?
                && !launch.starts_with(preview.root())
            {
                return Ok(Write::Offer(Preview::Worktree(Box::new(preview))));
            }
            Ok(Write::Done)
        });
    }
    // The worker owns the session lock until its task has joined. Never trash
    // a replacement session if the worker switched while the menu was open.
    pub(super) fn finished(&mut self, id: Id, result: Result<()>) -> Result<()> {
        let worker = self.workers.remove(&id);
        if self.selected == Some(id) {
            self.selected = None;
            if self.inspector.tab != Tab::Processes {
                self.view(Tab::Chat);
            }
        }
        if let Some(pending) = self.deleting.as_mut()
            && pending.waiting.remove(&id)
        {
            if result.is_err() {
                self.deleting = None;
            } else {
                self.delete_when_closed();
            }
            return result;
        }
        result?;
        if let Some(session) = worker.and_then(|w| w.trash_on_exit) {
            self.trash(session);
        }
        Ok(())
    }
    pub(super) fn update(&mut self, id: Id, update: Update) {
        let Some(worker) = self.workers.get_mut(&id) else {
            return;
        };
        match update {
            Update::Settings if self.selected == Some(id) => self.open_settings(),
            Update::View(tab, language) if self.selected == Some(id) => {
                if tab == Tab::Notebook && language.is_some() {
                    worker.drafts.selected = language;
                }
                self.view(tab);
            }
            Update::RenameFailed(e) => self.error = clean(&format!("Cannot rename session: {e:#}")),
            Update::Done(tab, eval, result) => {
                let visible = self.selected == Some(id) && self.inspector.tab == tab;
                if tab == Tab::Notebook {
                    if let Some(target) = worker.evaluating.take() {
                        if visible {
                            self.inspector.complete_code(&target, result, eval);
                            self.reload();
                        } else if eval && result.is_ok() {
                            worker.drafts.clear(target.mode());
                        }
                    }
                } else if visible {
                    self.inspector.complete(result, eval);
                    self.reload();
                }
            }
            Update::Opening(meta) => {
                worker.session = Some(meta);
                if worker.keys.is_some() {
                    worker.state = AgentState::Starting;
                }
            }
            Update::Session(meta, feed, prefix, runtimes, drafts) => {
                if worker.state == AgentState::Starting {
                    worker.state = AgentState::Idle;
                }
                // Session refreshes can change the agent's selected provider. The
                // displayed tab remains local until the underlying slots change.
                let auto = drafts.is_none()
                    && !worker.runtimes.views.is_empty()
                    && !runtimes.views.is_empty();
                let changed = auto
                    && (worker.runtimes.views.len() != runtimes.views.len()
                        || worker
                            .runtimes
                            .views
                            .iter()
                            .zip(&runtimes.views)
                            .any(|(a, b)| !a.same_runtime(b)));
                if changed {
                    if self.selected == Some(id) && self.inspector.tab == Tab::Notebook {
                        self.inspector.refresh_code(&runtimes);
                    } else {
                        worker
                            .drafts
                            .retain(&runtimes.views.iter().map(|v| v.mode()).collect::<Vec<_>>());
                    }
                }
                let replaced = !auto && !runtimes.includes(&worker.runtimes.selected);
                if replaced {
                    worker.drafts.reset_views();
                    worker.evaluating = None;
                }
                if let Some(drafts) = drafts {
                    worker.drafts = *drafts;
                }
                worker.runtimes = runtimes;
                worker.prefix = prefix;
                self.external.remove(&meta.id);
                worker.opening = None;
                worker.session = Some(meta);
                worker.feed = feed;
                if self.selected == Some(id) && self.inspector.tab != Tab::Processes {
                    if replaced && self.inspector.tab == Tab::Notebook {
                        self.inspector.open(Tab::Chat, false);
                        self.display.tab(Tab::Chat);
                    } else {
                        self.reload();
                    }
                }
            }
            Update::Working(working) if worker.keys.is_some() => {
                if self.selected == Some(id) && self.inspector.tab == Tab::Notebook {
                    self.inspector.view_only = working && worker.evaluating.is_none();
                }
                worker.state = if working {
                    AgentState::Working
                } else {
                    AgentState::Idle
                };
            }
            Update::Theme(theme) => {
                self.appearance.send_modify(|a| a.theme = theme);
            }
            _ => {}
        }
    }
}
