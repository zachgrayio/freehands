//! Cross-cell commands belong to one live worker. They run in separate process
//! groups so the worker's own no-surviving-children check remains meaningful.
use super::{command, login, preview};
use anyhow::{Context, Result, ensure};
use process_wrap::tokio::ChildWrapper;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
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
    // A blocking spawn cannot be aborted once it starts. Keep its handle
    // across cancellation of the RPC so reset can reap the resulting group.
    starting: Option<AbortOnDropHandle<std::io::Result<Group>>>,
    pending: HashMap<u64, Job>,
}

struct Job {
    output: PathBuf,
    cancel: CancellationToken,
    task: AbortOnDropHandle<Result<i32>>,
}

// Tokio kill_on_drop alone only kills the leader on Unix. Also stop helpers
// when the leader exits normally, a cell resets, or spawning is interrupted.
struct Group {
    child: Box<dyn ChildWrapper>,
    killed: bool,
}
impl Drop for Group {
    fn drop(&mut self) {
        if !self.killed {
            let _ = self.child.start_kill();
        }
    }
}
impl Group {
    async fn supervise(mut self, stop: CancellationToken, timeout_s: u64) -> Result<i32> {
        let code = tokio::select! {
            status = self.child.inner_mut().wait() => status?.code().unwrap_or(-1),
            _ = tokio::time::sleep(Duration::from_secs(timeout_s)) => 124,
            _ = stop.cancelled() => 124,
        };
        self.finish().await?;
        Ok(code)
    }

    async fn finish(mut self) -> Result<()> {
        // Even a successful leader can leave helpers writing to our output.
        // On Unix the group may already be gone after reaping the leader.
        if let Err(error) = self.child.start_kill() {
            #[cfg(unix)]
            if error.raw_os_error() == Some(libc::ESRCH) {
                self.killed = true;
                return Ok(());
            }
            return Err(error.into());
        }
        self.killed = true;
        self.child.wait().await?;
        Ok(())
    }
}

impl Jobs {
    pub(super) fn new(cwd: &Path, session: &Path, exe: PathBuf) -> Self {
        Self {
            cwd: cwd.into(),
            session: session.into(),
            exe,
            starting: None,
            pending: HashMap::new(),
        }
    }

    pub(super) async fn shutdown(&mut self) -> Result<()> {
        let mut result = Ok(());
        for job in self.pending.values() {
            job.cancel.cancel();
        }
        if let Some(starting) = self.starting.take() {
            starting.abort();
            if let Ok(Ok(group)) = starting.await {
                result = group.finish().await;
            }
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
                let mut cmd = command(&program);
                cmd.command_mut()
                    .current_dir(&self.cwd)
                    .args(args)
                    .envs(login::vars().iter().map(|(k, v)| (k, v)))
                    .env("FREEHANDS_EXE", &self.exe)
                    .env("FREEHANDS_SESSION", &self.session)
                    .stderr(file.try_clone()?)
                    .stdout(file);
                let cancel = turn.child_token();
                let stop = cancel.clone();
                let launch = tokio::task::spawn_blocking(move || {
                    if stop.is_cancelled() {
                        return Err(std::io::ErrorKind::Interrupted.into());
                    }
                    cmd.spawn().map(|child| Group {
                        child,
                        killed: false,
                    })
                });
                let result = self.starting.insert(AbortOnDropHandle::new(launch)).await;
                self.starting = None;
                let group = result??;
                let task = AbortOnDropHandle::new(tokio::spawn(
                    group.supervise(cancel.clone(), timeout_s),
                ));
                // A stale integer from a reset worker must not target a new job.
                use std::sync::atomic::{AtomicU64, Ordering};
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                self.pending.insert(
                    id,
                    Job {
                        output,
                        cancel,
                        task,
                    },
                );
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
        let wait = jobs.handle(br#"{"op":"await","id":1}"#, None);
        tokio::pin!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());
    }
    tokio::time::timeout(Duration::from_secs(2), jobs.shutdown()).await??;
    for mut rx in stopped {
        rx.try_recv().context("reset returned before job cleanup")?;
    }
    Ok(())
}
