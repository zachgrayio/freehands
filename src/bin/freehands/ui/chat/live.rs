//! Read-only views for the interval in which the turn task owns the Agent.
use super::{Input, Terminal, Ui, host::Tab, prompt::Slash};
use crate::ui::inspector::{Inspector, Intent, Runtimes};
use clap::ValueEnum;
use crossterm::event::{Event, KeyCode, KeyModifiers};
use freehands::{agent::Agent, peer::PeerView, session::Meta};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub(super) struct Views {
    home: PathBuf,
    meta: Meta,
    prefix: String,
    peers: Option<watch::Receiver<PeerView>>,
    notebook: Runtimes,
    browser: Option<Box<Inspector>>,
    refresh: Option<Instant>,
}

impl Views {
    pub fn new(a: &Agent) -> Self {
        Self {
            home: a.settings.home.clone(),
            meta: a.session.meta.clone(),
            prefix: a.context_prefix(),
            peers: a.peer_view(),
            notebook: Runtimes::new(a),
            browser: None,
            refresh: None,
        }
    }

    pub async fn command(&mut self, ui: &mut Ui, term: &mut Terminal, s: &str) {
        let raw = s.trim_start_matches('/');
        let (name, arg) = raw.split_once(' ').unwrap_or((raw, ""));
        let tab = match (Slash::from_str(name, false), arg.trim()) {
            (Ok(Slash::Processes), "") => Tab::Processes,
            (Ok(Slash::Peers), "" | "list") | (Ok(Slash::Outbox), "") => Tab::Outbox,
            (Ok(Slash::Audit), "") => Tab::Audit,
            (Ok(Slash::Trace), "") => Tab::Trace,
            (Ok(Slash::Edits), "") => Tab::Edits,
            (Ok(Slash::Notebook), "") => {
                ui.toggle_notebook();
                return;
            }
            (Ok(Slash::Code), "") => Tab::Notebook,
            (Ok(Slash::Code | Slash::Notebook), arg) if arg.starts_with("view ") => {
                let name = arg[5..].trim();
                let Some(view) = self.notebook.views.iter().find(|v| v.mode().name() == name)
                else {
                    ui.interaction
                        .notify("Choose a provider enabled in auto mode");
                    ui.prompt.set(s);
                    return;
                };
                ui.drafts.selected = Some(view.mode());
                Tab::Notebook
            }
            (Ok(Slash::Context), "") => Tab::Context,
            (Ok(Slash::Settings), "") => {
                ui.open_settings(&self.home, term).await;
                return;
            }
            (Ok(Slash::Help), "") => {
                ui.feed.help();
                return;
            }
            (Ok(Slash::Usage), "") => {
                ui.interaction.notify(format!(
                    "Context: {} / {} tokens · {}%  {}",
                    ui.context.used, ui.window, ui.percent, ui.footer
                ));
                return;
            }
            _ => {
                ui.interaction.notify("Command unavailable during a turn");
                ui.prompt.set(s);
                return;
            }
        };
        if let Some(mut browser) = ui.open_browser(tab, self.notebook.clone(), term).await {
            browser.view_only = true;
            self.browser = Some(Box::new(browser));
        }
        self.refresh = Some(Instant::now());
    }

    pub async fn loaded(&mut self) {
        match &mut self.browser {
            Some(browser) => browser.loaded().await,
            None => std::future::pending().await,
        }
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        term: &mut Terminal,
        control: &super::Control,
        start: Instant,
    ) -> anyhow::Result<()> {
        let Some(browser) = &mut self.browser else {
            return ui.draw(
                term,
                Some(super::Activity {
                    start,
                    control: Some(control),
                }),
            );
        };
        if self.refresh.is_some_and(|at| Instant::now() >= at) {
            self.meta.context = ui.context.used;
            browser.load(
                &self.home,
                Some(&self.meta),
                || self.prefix.clone(),
                || self.peers.as_ref().map(|p| p.borrow().clone()),
            );
            // The notebook reads shared snapshots on every paint. Avoid
            // repeatedly parsing entire transcripts and journals while idle.
            self.refresh = matches!(browser.tab, Tab::Processes | Tab::Outbox)
                .then(|| Instant::now() + Duration::from_secs(1));
        }
        term.draw(|f| {
            let area = f.area();
            *f.buffer_mut() = browser.draw((area.width, area.height), ui.theme.palette());
        })?;
        Ok(())
    }

    pub fn input(&mut self, ui: &mut Ui, event: Event) -> Input {
        let Some(browser) = &mut self.browser else {
            return ui.handle(event, false);
        };
        let interrupt = matches!(&event, Event::Key(k) if k.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(k.code, KeyCode::Char('c' | 'C' | 'q')) && k.kind == crossterm::event::KeyEventKind::Press);
        let action = if interrupt {
            ui.prompt.input(event)
        } else {
            match browser.input(event) {
                Some(Intent::Chat) => Input::None,
                Some(Intent::Refresh) => {
                    self.refresh = Some(Instant::now());
                    return Input::None;
                }
                // Never route an inspector action to a busy session.
                Some(Intent::Resume(_) | Intent::Send(_)) | None => return Input::None,
            }
        };
        ui.interaction.selection.clipboard = std::mem::take(&mut browser.interaction.clipboard);
        if browser.live_notebook {
            ui.drafts = browser.leave_notebook();
        }
        self.browser = None;
        action
    }

    pub fn refresh_code(&mut self, agent: &Agent) {
        self.notebook = Runtimes::new(agent);
        if let Some(browser) = &mut self.browser
            && browser.live_notebook
        {
            browser.refresh_code(&self.notebook);
        }
    }

    pub fn finish(self) -> Option<Inspector> {
        self.browser.map(|mut browser| {
            browser.unlock();
            *browser
        })
    }
}
