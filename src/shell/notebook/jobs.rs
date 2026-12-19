//! Cross-cell commands belong to one live worker. They run in separate process
//! groups so the worker's own no-surviving-children check remains meaningful.
use super::{command, login, preview};
use anyhow::{Context, Result, ensure};
use process_wrap::tokio::ChildWrapper;
use serde::Deserialize;
use serde_json::{Value, json};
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

pub(super) struct Jobs {
    cwd: PathBuf,
    session: PathBuf,
    exe: PathBuf,
    next: u64,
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
        tokio::select! {
            status = self.child.inner_mut().wait() => return Ok(status?.code().unwrap_or(-1)),
            _ = tokio::time::sleep(Duration::from_secs(timeout_s)) => (),
            _ = stop.cancelled() => (),
        }
        self.child.start_kill()?;
        self.killed = true;
        self.child.wait().await?;
        Ok(124)
    }
}

impl Jobs {
    pub(super) fn new(cwd: &Path, session: &Path, exe: PathBuf) -> Self {
        Self {
            cwd: cwd.into(),
            session: session.into(),
            exe,
            next: 1,
            pending: HashMap::new(),
        }
    }

    pub(super) async fn handle(
        &mut self,
        data: &[u8],
        allowed: Option<&CancellationToken>,
    ) -> Result<Value> {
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
                let group = tokio::task::spawn_blocking(move || {
                    cmd.spawn().map(|child| Group {
                        child,
                        killed: false,
                    })
                })
                .await??;
                let cancel = turn.child_token();
                let task = AbortOnDropHandle::new(tokio::spawn(
                    group.supervise(cancel.clone(), timeout_s),
                ));
                let id = self.next;
                self.next += 1;
                self.pending.insert(
                    id,
                    Job {
                        output,
                        cancel,
                        task,
                    },
                );
                Ok(json!(id))
            }
            Request::Poll { id } => {
                let job = self.pending.get(&id).context("Unknown or collected job")?;
                Ok(json!(job.task.is_finished()))
            }
            Request::Await { id } => {
                let job = self
                    .pending
                    .remove(&id)
                    .context("Unknown or collected job")?;
                let code = job.task.await??;
                let output = preview(&job.output, 40_000).await?;
                Ok(json!({"code":code, "output":output}))
            }
            Request::Cancel { id } => {
                let job = self
                    .pending
                    .remove(&id)
                    .context("Unknown or collected job")?;
                job.cancel.cancel();
                job.task.await??;
                Ok(Value::Null)
            }
        }
    }
}
