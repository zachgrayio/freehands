//! One persistent worker per runner; independent inspections use disposable workers. No interpreter state in the TUI.
mod jobs;
pub(super) mod login;
pub(super) mod process;
#[cfg(windows)]
use super::command;
use super::{Args, monitor, preview};
use anyhow::{Context, Result, ensure};
use process_wrap::tokio::ChildWrapper;
use std::{
    ffi::OsStr,
    path::Path,
    process::Stdio,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct Notebook {
    state: Mutex<State>,
    pub(crate) view: NotebookView,
}

/// Read-only view of this runner, never reconstructed from recorded sessions.
#[derive(Clone, Default)]
pub struct NotebookView(Arc<RwLock<Arc<NotebookState>>>);

/// Current runtime only. Failed evaluations are visible but consume no slot.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct NotebookState {
    /// Number of successful evaluations still on the interpreter stack.
    pub depth: usize,
    /// Current cells and the most recent failed evaluation.
    pub cells: Vec<Arc<NotebookCell>>,
    /// Category, identifier and type or short scalar preview.
    pub bindings: Vec<(String, String, String)>,
    /// Operation being evaluated, with its start time.
    pub running: Option<(String, Instant)>,
    /// The interpreter has successfully replied at least once.
    pub live: bool,
}

/// A bounded preview, held in memory only while this worker owns the cell.
#[non_exhaustive]
pub struct NotebookCell {
    /// Submitted by the local REPL rather than the model.
    pub user: bool,
    /// Description supplied at submission.
    pub title: String,
    /// Source as submitted.
    pub code: String,
    /// Raw result without protocol status.
    pub output: String,
    /// Whether the interpreter rejected the phrase.
    pub failed: bool,
    /// Elapsed time for the worker reply and output preview.
    pub elapsed: Duration,
}
impl NotebookView {
    /// Inspect without acquiring the execution lock or evaluating a phrase.
    pub fn snapshot(&self) -> NotebookState {
        self.shared_snapshot().as_ref().clone()
    }

    /// Retain an immutable snapshot across a paint without holding a read
    /// guard or copying binding strings. Writers copy only if a reader overlaps.
    pub fn shared_snapshot(&self) -> Arc<NotebookState> {
        self.0
            .read()
            .map(|state| Arc::clone(&state))
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct State {
    worker: Option<Worker>,
    reset: bool,
}

struct Worker {
    view: NotebookView,
    child: Box<dyn ChildWrapper>,
    jobs: jobs::Jobs,
    ready: bool,
    #[cfg(unix)]
    leader: u32,
    #[cfg(windows)]
    stopped: bool,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Ok(mut view) = self.view.0.write() {
            *view = Arc::default();
        }
        #[cfg(windows)]
        if !self.stopped {
            let _ = self.child.start_kill();
        }
    }
}

impl Worker {
    async fn spawn(cwd: &Path, session: &Path, view: NotebookView) -> Result<Self> {
        login::prepare_notebook().await;
        let exe = std::env::current_exe()?;
        #[cfg(windows)]
        let mut cmd = command(&exe);
        #[cfg(windows)]
        cmd.command_mut().arg("--internal-ocaml");
        #[cfg(unix)]
        let mut cmd = super::isolated_command(&exe);
        #[cfg(unix)]
        cmd.command_mut()
            .arg("--internal-worker")
            .stderr(Stdio::piped());
        cmd.command_mut()
            .env("FREEHANDS_EXE", &exe)
            .envs(login::vars().iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .env("FREEHANDS_SESSION", session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // Assemble the command under the reservation's task-local writer scope,
        // but don't block polling the other jobs in this wave on process creation.
        let child = tokio::task::spawn_blocking(move || cmd.spawn()).await??;
        #[cfg(unix)]
        let mut child = child;
        #[cfg(unix)]
        let leader = tokio::time::timeout(
            Duration::from_secs(5),
            process::leader(
                child
                    .stderr()
                    .as_mut()
                    .context("Missing worker supervisor")?,
            ),
        )
        .await??;
        Ok(Self {
            #[cfg(unix)]
            leader,
            view,
            child,
            ready: false,
            #[cfg(windows)]
            stopped: false,
            jobs: jobs::Jobs::new(cwd, session, exe),
        })
    }

    async fn shutdown(&mut self) -> Result<()> {
        // On Unix the request pipe doubles as the supervisor's ownership lease.
        #[cfg(unix)]
        drop(self.child.stdin().take());
        #[cfg(windows)]
        {
            self.stopped = self.child.start_kill().is_ok();
        }
        let (status, jobs) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(self.child.wait(), self.jobs.shutdown())
        })
        .await
        .context("Timed out stopping notebook processes")?;
        status?;
        #[cfg(windows)]
        {
            self.stopped = true;
        }
        jobs.context("Stopping notebook jobs")
    }

    async fn submit(
        &mut self,
        request: &[u8],
        path: &Path,
        allow_spawn: Option<&CancellationToken>,
    ) -> Result<(i32, usize, Vec<(String, String, String)>)> {
        if !self.ready {
            let ready = self
                .child
                .stdout()
                .as_mut()
                .context("Missing notebook output")?
                .read_u8()
                .await?;
            if ready == 4 {
                let reply = self
                    .child
                    .stdout()
                    .as_mut()
                    .context("Missing startup diagnostic")?;
                let len = reply.read_u32().await? as usize;
                ensure!(len <= 8192, "Oversized startup diagnostic");
                let mut message = vec![0; len];
                reply.read_exact(&mut message).await?;
                anyhow::bail!(
                    "Notebook initialization failed: {}",
                    String::from_utf8_lossy(&message)
                );
            }
            ensure!(ready == 2, "Invalid notebook greeting");
            self.ready = true;
        }
        let input = self
            .child
            .stdin()
            .as_mut()
            .context("Missing notebook input")?;
        input.write_all(request).await?;
        // Status 3 is an in-cell job request, not a completed cell. Keep the
        // same cancellation, timeout and output monitoring around the full exchange.
        let (reply, status) = loop {
            let reply = self
                .child
                .stdout()
                .as_mut()
                .context("Missing notebook output")?;
            let status = reply.read_u8().await?;
            if status != 3 {
                break (reply, status);
            }
            let size = reply.read_u32().await? as usize;
            ensure!(size <= 1_000_000, "Oversized notebook job request");
            let mut data = vec![0; size];
            reply.read_exact(&mut data).await?;
            let result = self
                .jobs
                .handle(&data, path, allow_spawn)
                .await
                .unwrap_or_else(|e| jobs::Reply::Error {
                    error: e.to_string(),
                });
            let mut response = serde_json::to_vec(&result)?;
            response.push(b'\n');
            self.child
                .stdin()
                .as_mut()
                .context("Missing notebook input")?
                .write_all(&response)
                .await?;
        };
        ensure!(status <= 1, "Invalid notebook reply");
        let depth = reply.read_u32().await? as usize;
        let size = reply.read_u32().await? as usize;
        ensure!(size <= 2_000_000, "Oversized notebook snapshot");
        let mut data = vec![0; size];
        reply.read_exact(&mut data).await?;
        let bindings = serde_json::from_slice(&data).context("Invalid notebook bindings")?;
        // Drain foreground helpers before releasing this reservation. Reset
        // the worker only if we cannot verify cleanup.
        ensure!(self.alone().await?, "Notebook left a subprocess running");
        Ok((status.into(), depth, bindings))
    }

    #[cfg(windows)]
    async fn alone(&self) -> Result<bool> {
        // Managed builds belong to independent jobs, not the worker's job.
        // Allow ordinary process exit to settle before terminating helpers.
        let mut remaining = None;
        for (delay, terminate) in [
            (0, false),
            (10, false),
            (30, false),
            (60, true),
            (10, true),
            (40, true),
            (100, true),
            (200, false),
        ] {
            if delay != 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            remaining = monitor::notebook_members(&*self.child, terminate);
            if remaining.as_ref().is_some_and(Vec::is_empty) {
                return Ok(true);
            }
        }
        let extra = remaining.context("Cannot verify notebook job membership")?;
        anyhow::bail!("Notebook left a subprocess running: {}", extra.join(", "))
    }

    #[cfg(unix)]
    async fn alone(&mut self) -> Result<bool> {
        let leader = self.leader as i32;
        let census = || tokio::task::spawn_blocking(move || super::writers::alone(leader));
        if census().await?? {
            return Ok(true);
        }
        // Only the worker can safely signal its own group without risking
        // PID reuse. Require a fresh census even after acknowledgement.
        self.child
            .stdin()
            .as_mut()
            .context("Missing notebook input")?
            .write_all(b"drain\n")
            .await?;
        let ack = self
            .child
            .stdout()
            .as_mut()
            .context("Missing notebook output")?
            .read_u8()
            .await?;
        ensure!(ack == 5, "Invalid notebook cleanup reply");
        for delay in [10, 30, 60, 150] {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            if census().await?? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Notebook {
    pub(super) fn take_reset(&self) -> bool {
        // No call is in flight between tool batches. A worker can also die
        // while idle, before the agent has tried to submit another cell.
        let Ok(mut state) = self.state.try_lock() else {
            return false;
        };
        if let Some(worker) = &mut state.worker
            && let Ok(Some(_)) = worker.child.inner_mut().try_wait()
        {
            state.worker = None;
            state.reset = true;
        }
        std::mem::take(&mut state.reset)
    }

    pub(super) async fn finish_turn(&mut self) -> Result<()> {
        if let Some(worker) = self.state.get_mut().worker.as_mut() {
            tokio::time::timeout(Duration::from_secs(5), worker.jobs.shutdown())
                .await
                .context("Timed out stopping notebook jobs")??;
        }
        Ok(())
    }

    pub(crate) async fn reset(&mut self) -> Result<()> {
        let state = self.state.get_mut();
        if let Some(mut worker) = state.worker.take() {
            state.reset = true;
            worker.shutdown().await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run(
        &self,
        monitor: Option<&monitor::Monitor>,
        args: &Args,
        cwd: &Path,
        session: &Path,
        path: &Path,
        cancel: &CancellationToken,
        env: &[(&str, &OsStr)],
    ) -> Result<(String, i32)> {
        let inspect = matches!(args.action, Some(super::cell::Action::Inspect));
        // Keep code-derived titles local: peer status only gets explicit descriptions.
        let title = if inspect {
            String::new()
        } else if args.description.trim().is_empty() {
            crate::session::journal::tool_title(&args.command).collect::<String>()
        } else {
            args.description.clone()
        };
        // Serialize borrowed source directly, without a full JSON value tree
        // for each worker in a read wave.
        #[derive(serde::Serialize)]
        struct Request<'a> {
            action: Option<super::cell::Action>,
            description: &'a str,
            code: &'a str,
            output: &'a str,
            env: Vec<(&'a str, std::borrow::Cow<'a, str>)>,
        }
        let mut overrides: Vec<_> = env
            .iter()
            .map(|(key, value)| (*key, value.to_string_lossy()))
            .collect();
        if inspect {
            overrides.push(("GIT_OPTIONAL_LOCKS", "0".into()));
        }
        let mut request = serde_json::to_vec(&Request {
            action: args.action,
            description: &title,
            code: &args.command,
            output: path.to_str().context("Non-UTF8 notebook output path")?,
            env: overrides,
        })?;
        request.push(b'\n');
        // OCaml's toplevel, working directory and stdout are process-global.
        // Never share them (or the live inspector/reset state) with another call.
        let mut live;
        let mut isolated = State::default();
        let (slot, view) = if inspect {
            (&mut isolated, NotebookView::default())
        } else {
            live = self.state.lock().await;
            (&mut *live, self.view.clone())
        };
        ensure!(!cancel.is_cancelled(), "Interrupted");
        let fresh = slot.worker.is_none();
        // Taking ownership loses the worker on cancellation, including if
        // this future is dropped. Only a valid reply can put it back.
        let pending_reset = slot.reset;
        slot.reset = true;
        let mut worker = match slot.worker.take() {
            Some(worker) => {
                #[cfg(unix)]
                super::writers::reuse(worker.child.id().context("Notebook exited")?)?;
                worker
            }
            None => Worker::spawn(cwd, session, view.clone()).await?,
        };
        let started = Instant::now();
        if !inspect && let Ok(mut view) = view.0.write() {
            Arc::make_mut(&mut view).running = Some((title.chars().take(256).collect(), started));
        }
        let duration = Duration::from_secs(args.timeout_s.unwrap_or(120));
        let allow_spawn = (matches!(args.action, Some(super::cell::Action::Eval))
            && args.editing.is_empty()
            && !super::writers::coordinated())
        .then_some(cancel);
        let status = {
            let observe = monitor::observe(
                monitor,
                path,
                &args.command,
                &*worker.child,
                #[cfg(unix)]
                Some(worker.leader),
                fresh,
            );
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(anyhow::anyhow!("Interrupted")),
                _ = tokio::time::sleep(duration) => Err(anyhow::anyhow!("Timeout")),
                result = worker.submit(&request, path, allow_spawn) => result,
                never = observe => match never {},
            }
        };
        let (code, label, mut text) = match status {
            Ok((code, _, _)) if inspect => {
                // Do not release a parallel slot while its worker is still exiting.
                worker.shutdown().await?;
                (code, "inspect".to_owned(), preview(path, 40_000).await?)
            }
            Ok((code, depth, bindings)) => {
                let text = preview(path, 40_000).await;
                // Build the potentially large preview before taking the view lock.
                let cell = matches!(args.action, Some(super::cell::Action::Eval)).then(|| {
                    Arc::new(NotebookCell {
                        // Only Agent::user_notebook allocates outputs/user-*.txt.
                        user: path
                            .file_name()
                            .is_some_and(|s| s.to_string_lossy().starts_with("user-")),
                        title: title.chars().take(256).collect(),
                        code: args.command.chars().take(40_000).collect(),
                        output: text.as_ref().ok().cloned().unwrap_or_default(),
                        failed: code != 0,
                        elapsed: started.elapsed(),
                    })
                });
                if let Ok(mut view) = view.0.write() {
                    // If a paint still owns the previous snapshot, only the
                    // cell pointers survive this update, not the old bindings.
                    if Arc::get_mut(&mut view).is_none() {
                        *view = Arc::new(NotebookState {
                            cells: view.cells.clone(),
                            ..Default::default()
                        });
                    }
                    let view = Arc::make_mut(&mut view);
                    view.running = None;
                    view.live = true;
                    view.depth = depth;
                    view.bindings = bindings;
                    if !matches!(args.action, Some(super::cell::Action::Stack)) {
                        // At most the last evaluation is a failed, unstacked cell.
                        if view.cells.last().is_some_and(|cell| cell.failed) {
                            view.cells.pop();
                        }
                        if let Some(cell) = cell {
                            view.cells.push(cell);
                        } else {
                            view.cells.truncate(depth);
                        }
                    }
                }

                slot.worker = Some(worker);
                slot.reset = pending_reset;
                (
                    code,
                    if fresh { "new notebook" } else { "cell" }.to_owned(),
                    text?,
                )
            }
            Err(error) => {
                worker.shutdown().await?;
                (
                    124,
                    if inspect {
                        format!("{error}; inspect worker discarded")
                    } else {
                        format!("{error}; notebook reset, effects may persist")
                    },
                    preview(path, 40_000).await.unwrap_or_default(),
                )
            }
        };
        use std::fmt::Write;
        write!(text, "\n[{label} {code}]")?;
        Ok((text, code))
    }
}

#[cfg(test)]
#[test]
fn notebook_paints_share_a_snapshot_until_the_next_write() {
    let view = NotebookView::default();
    let first = view.shared_snapshot();
    assert!(Arc::ptr_eq(&first, &view.shared_snapshot()));
    Arc::make_mut(&mut view.0.write().expect("notebook view")).depth = 1;
    assert_eq!(first.depth, 0);
    assert_eq!(view.shared_snapshot().depth, 1);
    assert_eq!(view.snapshot().depth, 1);
}
