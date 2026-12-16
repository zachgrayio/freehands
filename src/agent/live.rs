//! Optional, read-only display of workspace changes during local commands.
//! Notifications are hints, never evidence of authorship or a substitute for
//! the TUI's independent comparison at the end of a turn.
use super::{Control, Event};
use crate::{
    session::{Session, journal, undo::Turn},
    workspace,
};
use notify::{Config, EventKind, RecommendedWatcher, Watcher};
use std::{sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::spawn_blocking};

pub(super) struct Live {
    turn: Arc<Turn>,
    before: Option<String>,
    latest: Option<Arc<String>>,
    signals: mpsc::Receiver<()>,
    _watcher: Option<RecommendedWatcher>,
}

impl Live {
    pub async fn new(s: &Session, turn: Arc<Turn>) -> Self {
        let dir = s.meta.cwd.clone();
        let session = s.dir.clone();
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
        Self {
            turn,
            before: None,
            latest: None,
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
    pub async fn during<F: Future>(&mut self, run: F, c: &Control) -> F::Output {
        self.before = self.turn.boundary().await.ok();
        let _ = self.signals.try_recv();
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
            if let Some(from) = &self.before {
                let diff = {
                    let preview = self.turn.command(from, true);
                    tokio::pin!(preview);
                    tokio::select! {
                        result=&mut run=>{let _=preview.await;return result},
                        diff=&mut preview=>diff,
                    }
                };
                if let Ok(diff) = diff {
                    self.publish(c, diff.text).await;
                }
            }
        }
    }
    pub async fn finish(&mut self, s: &Session, c: &Control) {
        let Some(from) = self.before.take() else {
            return;
        };
        // Always close the command with a real checkpoint, even when a write
        // races process exit and no notification has arrived yet.
        match self.turn.command(&from, false).await {
            Ok(diff) => {
                self.publish(c, diff.text.clone()).await;
                if !diff.text.is_empty() {
                    match journal::record_diff(
                        "inline_diff",
                        s,
                        "Workspace".into(),
                        diff.text,
                        diff.actions,
                    )
                    .await
                    {
                        Ok(actions) => c.emit(Event::Checkpoints(actions)).await,
                        Err(e) => {
                            c.emit(Event::Line(format!("Cannot save inline changes: {e}")))
                                .await
                        }
                    }
                }
            }
            Err(e) => {
                c.emit(Event::Line(format!("Cannot checkpoint command: {e}")))
                    .await
            }
        }
        self.latest = None;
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
