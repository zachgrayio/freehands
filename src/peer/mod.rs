//! Same-workspace coordination for local TUI and ACP sessions.
pub(crate) mod lifecycle;
mod roster;

mod bus;
mod cli;
#[cfg(feature = "gui")]
pub use cli::live_sessions;
pub use cli::{Command, run};
pub(crate) mod paths;

mod history;
mod state;
pub use history::{Activity, ActivityKind, History};
pub(crate) use state::Rejection;
mod view;
pub use view::{Peer, PeerView};
mod notes;
use crate::{
    agent::{Control, Event},
    auth::Settings,
    session::{Mode, Session, undo},
};
use anyhow::{Context, Result};
use paths::Paths;
use roster::gate::{
    Watermark,
    worker::{
        client::{PeerHandle, ReservationGuard},
        exchange::Update,
    },
};
use std::{path::PathBuf, time::Duration};
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) struct Peering {
    handle: PeerHandle,
    root: PathBuf,
    fold: bool,
    wait: Duration,
    seen: Option<Watermark>,
    pub(crate) view: watch::Receiver<PeerView>,
    previous: PeerView,
    pending: PeerView,
    status: bus::Snapshot,
    outbox: notes::Outbox,
    pub(crate) advisory: bool,
    advertise_editing: bool,
    #[cfg(windows)]
    notebook: bool,
}

fn excerpts(s: &Session) -> Vec<String> {
    let mut remaining = 8192;
    let mut parts = vec![];
    for item in s
        .items()
        .iter()
        .rev()
        .filter(|i| matches!(i["role"].as_str(), Some("assistant" | "user")))
        .take(6)
    {
        let Some(text) = item["content"]
            .as_str()
            .or_else(|| item["content"][0]["text"].as_str())
        else {
            continue;
        };
        let len = text.floor_char_boundary(text.len().min(remaining));
        if len > 0 {
            parts.push(text[..len].to_owned());
            remaining -= len;
        }
    }
    parts.reverse();
    parts
}

impl Peering {
    pub async fn connect(s: &Session, settings: &Settings) -> Result<Self> {
        let root = undo::resolved(&s.meta.cwd)?;
        let fold = undo::ignores_case(&root);
        let home = undo::resolved(&settings.home)?;
        let handle = PeerHandle::connect(&home, &root, Uuid::parse_str(&s.meta.id)?).await?;
        let view = handle.view().await?;
        let mut p = Self {
            root,
            fold,
            handle,
            view,
            previous: PeerView::default(),
            pending: PeerView::default(),
            wait: settings.peer_wait,
            seen: None,
            advisory: false,
            advertise_editing: settings.advertise_editing,
            #[cfg(windows)]
            notebook: settings.tool == crate::shell::ToolMode::Ocaml,
            outbox: notes::Outbox::new(s.dir.join("outbox.md")),
            status: bus::Snapshot {
                phase: "idle".into(),
                outbox_md: Some(String::new()),
                share_transcript: settings.peer_share,
                ..Default::default()
            },
        };
        #[cfg(windows)]
        if p.notebook {
            p.handle.notebook_job = Some(crate::shell::writers::Writers::new(Uuid::parse_str(
                &s.meta.id,
            )?)?);
        }
        p.publish(s).await?;
        Ok(p)
    }
    async fn publish(&mut self, s: &Session) -> Result<()> {
        self.status.title = s.meta.title.chars().take(128).collect();
        let recent = if self.status.share_transcript {
            excerpts(s)
        } else {
            vec![]
        };
        self.handle
            .update(Update::Status(self.status.clone(), recent))
            .await
    }
    pub async fn tool_phase(&mut self, s: &Session, phase: &str, read: bool) -> Result<()> {
        // Publish model-provided descriptions, never copy the user's prompt.
        if !phase.is_empty() && phase != "running" {
            self.status.task = phase.chars().take(160).collect();
        }
        if read && !self.solo() {
            self.status.phase = phase.chars().take(128).collect();
            self.handle.activity(self.status.phase.clone());
            Ok(())
        } else {
            self.phase(s, phase, None).await
        }
    }
    pub async fn phase(&mut self, s: &Session, phase: &str, task: Option<&str>) -> Result<()> {
        self.status.phase = phase.chars().take(128).collect();
        if let Some(t) = task {
            self.status.task = t.chars().take(160).collect();
        }
        self.publish(s).await
    }
    pub async fn command(&mut self, s: &Session, arg: &str) -> Result<String> {
        match arg.trim() {
            "share on" | "share off" => {
                self.status.share_transcript = arg.trim() == "share on";
                self.publish(s).await?;
                Ok(format!("Peer excerpts: {}", self.status.share_transcript))
            }
            "" => Ok(serde_json::to_string_pretty(&self.view.borrow().peers)?),
            a if a.starts_with("say ") && a.len() <= 1028 => {
                self.handle.update(Update::Say(None, a[4..].into())).await?;
                Ok("Published note (delivery unconfirmed)".into())
            }
            _ => anyhow::bail!("Use /peers [share on|off|say MESSAGE]"),
        }
    }
    pub(crate) fn user_cell_finished(&mut self) {
        self.outbox.skip_user_changes();
    }
    pub async fn reload(&mut self, s: &Session, c: &Control) -> Result<()> {
        match self.outbox.check() {
            Ok(Some(text)) if self.status.outbox_md.as_ref() != Some(&text) => {
                self.status.outbox_md = Some(text);
                self.publish(s).await?;
            }
            Err(w) => c.emit(Event::Line(w.into())).await,
            _ => (),
        }
        Ok(())
    }
    pub async fn prepare(&mut self, mode: Mode) -> Result<String> {
        let seen = self.handle.observe().await?;
        self.advisory |= !seen.alone();
        self.seen = Some(seen.for_tools());
        self.pending = self.view.borrow().clone();
        self.advisory |= !self.pending.departures.is_empty();
        Ok(notes::digest(
            &self.previous,
            &self.pending,
            mode == Mode::Api,
            self.advertise_editing,
        ))
    }
    pub fn accepted(&mut self) {
        self.previous = std::mem::take(&mut self.pending);
    }
    pub fn solo(&self) -> bool {
        self.seen.as_ref().is_some_and(Watermark::alone)
    }
    fn paths(&self, names: &[String]) -> Result<Paths> {
        let names = names.iter().map(String::as_str).collect::<Vec<_>>();
        Paths::normalize(&self.root, self.fold, &names)
    }
    pub async fn restore(&mut self, paths: &[String]) -> Result<ReservationGuard> {
        let seen = self.handle.observe().await?;
        let paths = self.paths(paths)?;
        self.handle
            .reserve(
                &seen,
                paths,
                self.wait,
                &tokio_util::sync::CancellationToken::new(),
                || {},
            )
            .await
    }
    pub fn is_read(&self, editing: &[String], c: &Control) -> bool {
        // An absent field only means read if the request offered write intent.
        self.advertise_editing && (c.workspace.is_some() || self.advisory) && editing.is_empty()
    }
    pub async fn claim(&mut self, editing: &[String], c: &Control) -> Result<ReservationGuard> {
        let seen = self.seen.as_ref().context("No peer observation")?;
        // Polls, tests and builds may depend on a peer writing while they run.
        // Don't reserve anything or refresh the watermark for later writes.
        if self.is_read(editing, c) {
            return Ok(self.handle.read());
        }
        let paths = if editing.is_empty() || !self.advertise_editing {
            Paths::workspace()
        } else {
            self.paths(editing)?
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let reserve = self
            .handle
            .reserve(seen, paths.clone(), self.wait, &c.cancel, || {
                let _ = tx.send(());
            });
        tokio::pin!(reserve);
        tokio::select! {
            result=&mut reserve=>result,
            Ok(())=rx=>{let message = self.view.borrow().waiting(&paths);
                c.emit(Event::Line(message)).await; reserve.await}
        }
    }
    pub async fn complete(
        &self,
        guard: ReservationGuard,
        result: Option<undo::Observation>,
    ) -> Result<()> {
        let Some(undo::Observation {
            observed,
            edited: mut files,
            before,
            after,
        }) = result
        else {
            // Without a snapshot, only an admitted writer can invalidate the workspace.
            let changes = guard.reserved().then(Paths::workspace);
            return guard.complete(changes).await;
        };
        if observed.is_empty() {
            return guard.complete(None).await;
        }
        let paths = self.paths(&observed).unwrap_or_else(|_| Paths::workspace());
        guard.complete(Some(paths)).await?;
        files.sort();
        if files.iter().map(String::len).sum::<usize>() > 4096 || files.len() > 128 {
            files = vec![".".into()]
        }
        self.handle
            .update(Update::Edited(
                files,
                before,
                after,
                self.status.phase.clone(),
            ))
            .await
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod benchmark;
