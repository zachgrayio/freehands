//! Refresh the sidebar, switch tabs and route frames and input to the selected worker.
use super::{Desktop, Request, catalog};
use crate::ui::{
    clean,
    inspector::{Command, Intent},
};
use anyhow::{Context, Result, ensure};
use crossterm::event::{Event, KeyCode, KeyModifiers};
use freehands_gui::{Action, AgentState, Tab};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Stylize,
    widgets::{Paragraph, Widget, Wrap},
};
use std::sync::Arc;

impl Desktop {
    // Input, agent progress and shutdown must not wait for a disk scan.
    pub(super) fn refresh(&mut self, scans: &mut tokio::task::JoinSet<Result<catalog::Catalog>>) {
        let active = self.active();
        let meta = active.and_then(|w| w.session.as_deref());
        let folder = meta
            .map(|m| m.cwd.display().to_string())
            .unwrap_or_default();
        let feed = active.and_then(|w| w.feed.clone());
        let ready = active.is_none_or(|w| w.session.is_some() && w.state != AgentState::Starting);
        self.display.listen(folder, feed);
        self.display.status(
            self.theme.borrow().name(),
            ready && !self.preferences.active(),
        );
        self.paint();
        self.apply_catalog();
        if scans.is_empty() {
            self.scan(scans);
        }
    }
    pub(super) fn scan(&self, scans: &mut tokio::task::JoinSet<Result<catalog::Catalog>>) {
        let home = self.settings.home.clone();
        let launch = self.launch.clone();
        scans.spawn_blocking(move || catalog::Catalog::load(&home, launch));
    }
    pub(super) fn apply_catalog(&self) {
        let active = self.active();
        let (mut groups, heading) = self.catalog.project(
            active
                .and_then(|w| w.session.as_ref())
                .map(|m| m.id.as_str()),
            self.workers
                .values()
                .filter_map(|w| Some((w.session.as_deref()?, w.state))),
            &self.external,
        );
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
        self.display
            .workspaces(groups, heading, &self.catalog.leftovers);
    }
    pub(super) fn view(&mut self, tab: Tab) {
        if self.inspector.tab == tab {
            return;
        }
        let worker = self.selected.and_then(|id| self.workers.get_mut(&id));
        let draft = (self.inspector.tab == Tab::Notebook).then(|| self.inspector.leave_notebook());
        self.inspector.open(
            tab,
            worker
                .as_ref()
                .is_some_and(|w| w.notebook.mode().is_notebook()),
        );
        if let Some(w) = worker {
            if let Some(draft) = draft {
                w.draft = draft;
            }
            if tab == Tab::Notebook {
                self.inspector.attach(w.notebook.clone());
                self.inspector
                    .enter_notebook(std::mem::take(&mut w.draft), w.evaluating);
            }
        }
        self.display.tab(tab);
        self.reload();
    }
    pub(super) fn reload(&mut self) {
        if self.inspector.tab == Tab::Chat {
            return;
        }
        let worker = self.selected.and_then(|id| self.workers.get(&id));
        if let Some(worker) = worker
            && self.inspector.tab == Tab::Notebook
        {
            self.inspector.attach(worker.notebook.clone());
        }
        self.inspector.load(
            &self.settings.home,
            worker.and_then(|w| w.session.as_deref()),
            || worker.map(|w| w.prefix.clone()).unwrap_or_default(),
            || {
                worker
                    .and_then(|w| w.feed.as_ref())
                    .map(|rx| rx.borrow().clone())
            },
        );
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
                        mode: worker.notebook.mode(),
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
    pub(super) fn paint(&mut self) {
        if self.paused {
            let (w, h) = self.display.size();
            let mut buffer = Buffer::empty(Rect::new(0, 0, w, h));
            let p = self.theme.borrow().palette();
            Paragraph::new("Input queue full. Some input was lost. Press Esc to resume and check your draft before sending.")
                .bg(p.base).fg(p.warn).wrap(Wrap { trim: false }).render(buffer.area, &mut buffer);
            self.display.present(Arc::new(buffer));
            return;
        }
        if self.preferences.active() {
            let (w, h) = self.display.size();
            let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
            self.preferences
                .draw(&mut buf, self.theme.borrow().palette());
            self.display.present(Arc::new(buf));
            return;
        }
        if self.inspector.tab != Tab::Chat {
            let buf = self
                .inspector
                .draw(self.display.size(), self.theme.borrow().palette());
            self.display.present(Arc::new(buf));
            return;
        }
        // Release the worker watch guard before publishing to the renderer.
        let frame = self
            .active()
            .and_then(|worker| worker.frame.borrow().clone());
        if let Some(frame) = frame {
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
    pub(super) fn route(&mut self, event: Event) -> bool {
        if self.paused {
            if matches!(event, Event::Key(k) if k.code == KeyCode::Esc) {
                self.paused = false;
                self.paint();
            } else if matches!(event, Event::Resize(..)) {
                self.paint();
            }
            return true;
        }
        if self.preferences.active() {
            if let Event::Resize(w, h) = event
                && let Some(worker) = self.active()
            {
                worker.input(Event::Resize(w, h));
            }
            self.preferences.input(event);
            if !self.preferences.active() {
                self.display.status(
                    self.theme.borrow().name(),
                    self.active().is_none_or(|w| w.session.is_some()),
                );
            }
            self.paint();
            return true;
        }
        if self.inspector.tab != Tab::Chat {
            if let Event::Resize(w, h) = event
                && let Some(worker) = self.active()
            {
                worker.input(Event::Resize(w, h));
            }
            if let Some(intent) = self.inspector.input(event)
                && let Err(e) = self.inspect(intent)
            {
                self.inspector.notice = clean(&format!("{e:#}"));
            }
            self.paint();
            return true;
        }
        if let Some(worker) = self.active() {
            // Never await a worker here: it may itself be waiting for us to drain updates.
            let resize = matches!(event, Event::Resize(..));
            if !worker.input(event) && !resize {
                self.paused = true;
                self.paint();
            }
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
}
