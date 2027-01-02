//! Optional, read-only display of workspace changes during local commands.
//! Notifications are hints, never evidence of authorship or a substitute for
//! the TUI's independent comparison at the end of a turn.
use super::{Control, Event};
use crate::{
    session::{
        Session, journal,
        undo::{Diff, IgnoredTargets, Observation, Turn},
    },
    workspace,
};
use notify::{Config, EventKind, RecommendedWatcher, Watcher};
use std::{sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::spawn_blocking};

pub(super) struct Live {
    turn: Arc<Turn>,
    before: Option<(String, usize, IgnoredTargets)>,
    latest: Option<Arc<String>>,
    verified: Option<String>,
    signals: mpsc::Receiver<()>,
    _watcher: Option<RecommendedWatcher>,
}

impl Live {
    // Headless exec still verifies and journals command boundaries, but has
    // no consumer for filesystem previews. Leave the signal channel closed.
    pub async fn solo(s: &Session, label: &str) -> anyhow::Result<(Self, Arc<Turn>)> {
        let turn = Arc::new(
            crate::session::undo::Snapshots::new(s)?
                .checkpoint_for(label, true)
                .await?,
        );
        let (_, signals) = mpsc::channel(1);
        Ok((Self::with_signals(turn.clone(), signals, None), turn))
    }

    pub async fn new(s: &Session, turn: Arc<Turn>) -> Self {
        // FSEvents reports canonical paths (notably /private/var rather than
        // /var on macOS). Match those paths against canonical watch roots.
        let dir = s
            .meta
            .cwd
            .canonicalize()
            .unwrap_or_else(|_| s.meta.cwd.clone());
        let session = s.dir.canonicalize().unwrap_or_else(|_| s.dir.clone());
        let (send, signals) = mpsc::channel(1);
        let root = dir.clone();
        let watcher = spawn_blocking(move || -> notify::Result<_> {
            let cwd = root.clone();
            let mut watcher = RecommendedWatcher::new(
                move |event: notify::Result<notify::Event>| {
                    if let Ok(e) = event
                        && !e.need_rescan()
                        && (matches!(e.kind, EventKind::Access(_))
                            || !e
                                .paths
                                .iter()
                                .any(|p| !p.starts_with(&session) && workspace::relevant(&cwd, p)))
                    {
                        return;
                    }
                    let _ = send.try_send(());
                },
                Config::default().with_follow_symlinks(false),
            )?;
            workspace::watch(&mut watcher, &root)?;
            Ok(watcher)
        })
        .await
        .ok()
        .and_then(Result::ok);
        Self::with_signals(turn, signals, watcher)
    }
    fn with_signals(
        turn: Arc<Turn>,
        signals: mpsc::Receiver<()>,
        watcher: Option<RecommendedWatcher>,
    ) -> Self {
        Self {
            turn,
            before: None,
            latest: None,
            verified: None,
            signals,
            _watcher: watcher,
        }
    }
    async fn publish(&mut self, c: &Control, text: Arc<String>) {
        if self.latest.as_deref().map_or("", String::as_str) != text.as_str() {
            c.emit(Event::Workspace(text.clone())).await;
        }
        self.latest = Some(text);
    }
    pub async fn during<F: Future>(
        &mut self,
        run: F,
        c: &Control,
        commands: usize,
        declared: Option<&[String]>,
    ) -> F::Output {
        self.verified = None;
        self.before = match self.turn.boundary().await {
            Ok(id) => {
                let ignored = self.turn.ignored_targets(declared.unwrap_or_default());
                Some((id, commands, ignored))
            }
            Err(error) => {
                c.snapshot_warning(error).await;
                None
            }
        };
        let _ = self.signals.try_recv();
        // Later calls in a bounded wave can start after an earlier call exits.
        // Never attach an inline preview to one of those calls. Verify the
        // complete interval once in finish(), including on cancellation.
        if commands > 1 || declared.is_some_and(<[String]>::is_empty) {
            return run.await;
        }
        tokio::pin!(run);
        loop {
            tokio::select! {
                result=&mut run=>return result,
                signal=self.signals.recv()=>if signal.is_none(){return run.await},
            }
            tokio::select! {
                result=&mut run=>return result,
                _=tokio::time::sleep(Duration::from_millis(90))=>(),
            }
            let _ = self.signals.try_recv();
            if let Some((from, _, _)) = &self.before {
                let diff = {
                    let preview = self.turn.live_patch(from, declared);
                    tokio::pin!(preview);
                    tokio::select! {
                        result=&mut run=>{let _=preview.await;return result},
                        diff=&mut preview=>diff,
                    }
                };
                if let Ok(text) = diff {
                    self.publish(c, text).await;
                }
            }
        }
    }
    #[cfg(test)]
    pub async fn finish(&mut self, s: &Session, c: &Control) {
        if let Some((diff, _)) = self.verify(c, false, None, Default::default()).await {
            self.save(s, c, diff, 1).await;
        }
    }
    pub async fn verify(
        &mut self,
        c: &Control,
        coordinated: bool,
        declared: Option<&[String]>,
        writes: freehands_code_mode::WriteLog,
    ) -> Option<(Diff, Observation)> {
        let (from, commands, ignored) = self.before.take()?;
        match self
            .turn
            .verify_targets(&from, coordinated, declared, ignored.with_writes(writes))
            .await
        {
            Ok((mut diff, change)) => {
                self.verified = Some(change.after.clone());
                if commands > 1 {
                    // A read wave has only one boundary. Never guess which tool wrote.
                    diff.edits = None;
                    if !change.observed.is_empty() {
                        c.emit(Event::Line(
                            "Workspace changed during a parallel read batch".into(),
                        ))
                        .await;
                    }
                }
                Some((diff, change))
            }
            Err(e) => {
                self.latest = None;
                c.snapshot_warning(e).await;
                None
            }
        }
    }
    // The previous local command's boundary is evidence of changes, not of
    // their author. Never attribute a preview to a particular peer or ticket.
    pub async fn overlap(&self, declared: &[String]) -> Option<String> {
        let from = self.verified.as_deref()?;
        self.turn
            .preview_diff(from)
            .await
            .ok()?
            .overlap_preview(declared)
    }
    pub async fn save(&mut self, s: &Session, c: &Control, diff: Diff, commands: usize) {
        self.publish(c, diff.text.clone()).await;
        self.latest = None;
        if diff.text.is_empty() {
            return;
        }
        if !diff.ignored_previews.is_empty() {
            c.emit(Event::IgnoredPreviews(diff.ignored_previews)).await;
        }
        let title = if commands > 1 {
            "Workspace during parallel reads"
        } else {
            "Workspace"
        };
        match journal::record_diff("inline_diff", s, title.into(), diff.text, diff.actions).await {
            Ok(actions) => c.emit(Event::Checkpoints(actions)).await,
            Err(e) => {
                c.emit(Event::Line(format!("Cannot save inline changes: {e}")))
                    .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Mode, undo};
    use std::{fs, time::Instant};

    #[tokio::test]
    async fn command_changes_update_live_and_save_only_the_final_version() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let cwd = project.path();
        let session = Session::open(
            home.path(),
            cwd,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let file = cwd.join("a.txt");
        fs::write(&file, "original")?;
        let turn = Arc::new(undo::Snapshots::new(&session)?.checkpoint("edit").await?);
        let (c, mut rx) = Control::new();
        let mut live = Live::new(&session, turn.clone()).await;
        let watching = live._watcher.is_some();
        let start = Instant::now();
        live.during(
            async {
                fs::write(&file, "temporary")?;
                if watching {
                    let Some(Event::Workspace(patch)) =
                        tokio::time::timeout(Duration::from_secs(5), rx.recv()).await?
                    else {
                        panic!("expected live preview")
                    };
                    assert!(patch.contains("+temporary"));
                    eprintln!("Live preview after {:?}", start.elapsed());
                }
                fs::write(&file, "final")?;
                Ok::<_, anyhow::Error>(())
            },
            &c,
            1,
            None,
        )
        .await?;
        live.finish(&session, &c).await;
        let Some(Event::Workspace(patch)) = rx.try_recv().ok() else {
            panic!("expected final preview")
        };
        assert!(patch.contains("-original") && patch.contains("+final"));
        let Some(Event::Checkpoints(actions)) = rx.try_recv().ok() else {
            panic!("expected checkpoint")
        };
        assert_eq!(actions.len(), 1);
        let mut saved = Vec::new();
        journal::replay_text(&session.dir, &Default::default(), |_, text| {
            saved.push(text.to_owned())
        })?;
        assert_eq!(saved.len(), 1);
        assert_eq!(journal::read_diff(&session.dir, &saved[0])?.1, *patch);
        turn.finish().await?;
        actions["M a.txt"].apply(&session).await?;
        assert_eq!(fs::read_to_string(file)?, "original");
        Ok(())
    }
}
