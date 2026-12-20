//! Cross-cell commands belong to one live worker. They run in separate process
//! groups so the worker's own no-surviving-children check remains meaningful.
use super::super::monitor::history;
use super::{login, preview, process};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Request {
    Spawn {
        program: String,
        args: Vec<String>,
        timeout_s: u64,
    },
    Poll {
        id: u64,
    },
    Await {
        id: u64,
    },
    Cancel {
        id: u64,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Reply {
    Spawned(u64),
    Finished(bool),
    Collected { code: i32, output: String },
    Cancelled,
    Error { error: String },
}

pub(super) struct Jobs {
    cwd: PathBuf,
    session: PathBuf,
    exe: PathBuf,
    pending: HashMap<u64, Job>,
}

struct Job {
    output: PathBuf,
    cancel: CancellationToken,
    task: AbortOnDropHandle<Result<i32>>,
}

impl Jobs {
    pub(super) fn new(cwd: &Path, session: &Path, exe: PathBuf) -> Self {
        Self {
            cwd: cwd.into(),
            session: session.into(),
            exe,
            pending: HashMap::new(),
        }
    }

    pub(super) async fn shutdown(&mut self) -> Result<()> {
        let mut result = Ok(());
        for job in self.pending.values() {
            job.cancel.cancel();
        }
        for (_, job) in self.pending.drain() {
            // Drain every supervisor even if an earlier one failed.
            result = result.and(
                job.task
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|r| r.map(|_| ())),
            );
        }
        result
    }

    pub(super) async fn handle(
        &mut self,
        data: &[u8],
        parent: &Path,
        allowed: Option<&CancellationToken>,
    ) -> Result<Reply> {
        match serde_json::from_slice(data)? {
            Request::Spawn {
                program,
                args,
                timeout_s,
            } => {
                let turn = allowed
                    .context("spawn needs an unpeered eval without edits; use run instead")?;
                ensure!((1..=86400).contains(&timeout_s), "Invalid job timeout");
                ensure!(
                    self.pending.len() < 8,
                    "Eight outstanding jobs; await or cancel one first"
                );
                let output = self
                    .session
                    .join(format!("outputs/job-{}.txt", uuid::Uuid::new_v4()));
                let file = tokio::fs::File::create_new(&output).await?.into_std().await;
                let mut cmd = process::command(&self.exe, &program, timeout_s, file)?;
                cmd.command_mut()
                    .current_dir(&self.cwd)
                    .args(args)
                    .envs(login::vars().iter().map(|(k, v)| (k, v)))
                    .env("FREEHANDS_EXE", &self.exe)
                    .env("FREEHANDS_SESSION", &self.session);
                // A stale integer from a reset worker must not target a new job.
                use std::sync::atomic::{AtomicU64, Ordering};
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let cancel = turn.child_token();
                let stop = cancel.clone();
                let path = output.clone();
                let launch = process::Launch {
                    cmd,
                    id,
                    program,
                    timeout_s,
                    log: history::job_log(parent),
                };
                let (tx, rx) = tokio::sync::oneshot::channel();
                let task = AbortOnDropHandle::new(tokio::spawn(async move {
                    launch.run(&path, stop, tx).await
                }));
                // Register before the first await: even an interrupted blocking
                // spawn has a supervisor for reset to cancel and join.
                self.pending.insert(
                    id,
                    Job {
                        output,
                        cancel,
                        task,
                    },
                );
                if rx.await.is_err() {
                    let job = self.pending.remove(&id).context("Missing launching job")?;
                    job.task.await??;
                    anyhow::bail!("Job exited before startup");
                }
                Ok(Reply::Spawned(id))
            }
            Request::Poll { id } => {
                let job = self.pending.get(&id).context("Unknown or collected job")?;
                Ok(Reply::Finished(job.task.is_finished()))
            }
            op @ (Request::Await { id } | Request::Cancel { id }) => {
                // Keep ownership in pending while waiting. If the cell times
                // out, shutdown still has the supervisor to signal and join.
                let job = self
                    .pending
                    .get_mut(&id)
                    .context("Unknown or collected job")?;
                let cancel = matches!(op, Request::Cancel { .. });
                if cancel {
                    job.cancel.cancel();
                }
                let result = (&mut job.task).await;
                let job = self.pending.remove(&id).context("Missing completed job")?;
                let code = result??;
                if cancel {
                    return Ok(Reply::Cancelled);
                }
                let output = preview(&job.output, 40_000).await?;
                Ok(Reply::Collected { code, output })
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn interrupted_await_stays_owned_until_shutdown_joins_all_jobs() -> Result<()> {
    let mut jobs = Jobs::new(Path::new("."), Path::new("."), PathBuf::new());
    let mut stopped = Vec::new();
    for id in 1..=2 {
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        stopped.push(rx);
        let task = AbortOnDropHandle::new(tokio::spawn(async move {
            stop.cancelled().await;
            tokio::task::yield_now().await;
            let _ = tx.send(());
            Ok(124)
        }));
        jobs.pending.insert(
            id,
            Job {
                output: PathBuf::new(),
                cancel,
                task,
            },
        );
    }
    {
        let wait = jobs.handle(br#"{"op":"await","id":1}"#, Path::new("."), None);
        tokio::pin!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());
    }
    tokio::time::timeout(std::time::Duration::from_secs(2), jobs.shutdown()).await??;
    for mut rx in stopped {
        rx.try_recv().context("reset returned before job cleanup")?;
    }
    Ok(())
}
