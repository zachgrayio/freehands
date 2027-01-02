//! One persistent worker per runner; independent inspections use disposable workers. No interpreter state in the TUI.
mod activity;
pub use activity::InspectionState;
mod jobs;
pub(super) mod login;
pub(crate) mod pool;
pub(super) mod process;
#[cfg(windows)]
use super::command;
use super::{Args, ToolMode, monitor, preview};
use anyhow::{Context, Result, ensure};
use freehands_code_mode::{self as protocol, Host, Worker as Response};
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
    pub(super) pool: pool::Pool,
    pub(crate) view: NotebookView,
}

/// Read-only view of this runner, never reconstructed from recorded sessions.
#[derive(Clone, Default)]
pub struct NotebookView {
    state: Arc<RwLock<Arc<NotebookState>>>,
    inspections: Arc<RwLock<Arc<InspectionState>>>,
    pub(crate) provider: Option<ToolMode>,
}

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
    /// A previously attached interpreter was lost. Cleared on the next reply.
    pub reset: bool,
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
    /// Unique invocation output. Match display events by path, never by source text.
    pub output_file: Option<std::path::PathBuf>,
    /// Bounded preview only. Keeping it for display does not pin the private row cache.
    pub table: Option<Arc<protocol::TablePreview>>,
    /// Private live-only row cache, removed with the final cell snapshot.
    pub table_file: Option<tempfile::TempPath>,
    /// Whether the interpreter rejected the phrase.
    pub failed: bool,
    /// Elapsed time for the worker reply and output preview.
    pub elapsed: Duration,
    /// Monotonic time for interleaving inspections and live cells in the UI.
    pub completed_at: Instant,
}
impl NotebookView {
    /// Empty view while the GUI waits for the session's actual worker.
    pub fn empty(mode: ToolMode) -> Self {
        Self {
            provider: Some(mode),
            ..Default::default()
        }
    }
    /// Identity survives clones and cell updates, but not a change of runtime.
    pub fn same_runtime(&self, other: &Self) -> bool {
        self.provider == other.provider && Arc::ptr_eq(&self.state, &other.state)
    }
    /// Language used by this session's notebook.
    pub fn mode(&self) -> ToolMode {
        self.provider
            .or_else(|| ToolMode::preferred().ok())
            .unwrap_or_default()
    }
    /// Inspect without acquiring the execution lock or evaluating a phrase.
    pub fn snapshot(&self) -> NotebookState {
        self.shared_snapshot().as_ref().clone()
    }

    /// Retain an immutable snapshot across a paint without holding a read
    /// guard or copying binding strings. Writers copy only if a reader overlaps.
    pub fn shared_snapshot(&self) -> Arc<NotebookState> {
        self.state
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
    view: Option<NotebookView>,
    child: Box<dyn ChildWrapper>,
    jobs: jobs::Jobs,
    mode: ToolMode,
    ready: bool,
    #[cfg(target_os = "macos")]
    idle: bool,
    #[cfg(target_os = "macos")]
    control: Option<tokio::net::UnixStream>,
    #[cfg(unix)]
    leader: u32,
    #[cfg(windows)]
    stopped: bool,
    #[cfg(windows)]
    interpreter: Option<std::os::windows::io::OwnedHandle>,
}

// Stateless workers do not own their view. Clear the activity indicator even
// if the submission future is dropped before it returns a status.
struct CommandActivity<'a> {
    view: &'a NotebookView,
    started: Instant,
}
impl Drop for CommandActivity<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.view.state.write()
            && state
                .running
                .as_ref()
                .is_some_and(|(_, since)| *since == self.started)
        {
            Arc::make_mut(&mut state).running = None;
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(view) = &self.view
            && let Ok(mut view) = view.state.write()
        {
            *view = Arc::new(NotebookState {
                reset: self.ready,
                ..Default::default()
            });
        }
        #[cfg(windows)]
        if !self.stopped {
            let _ = self.child.start_kill();
        }
    }
}

impl Worker {
    async fn spawn(
        cwd: &Path,
        session: &Path,
        view: Option<NotebookView>,
        mode: ToolMode,
        probe: bool,
        stop: &CancellationToken,
    ) -> Result<Self> {
        stop.run_until_cancelled(login::prepare_notebook())
            .await
            .context("Interrupted")?;
        let exe = super::plugin::host_executable()?;
        let (program, args) = mode.worker()?;
        #[cfg(windows)]
        let mut cmd = command(&program);
        #[cfg(unix)]
        let mut cmd = super::isolated_command(&exe);
        #[cfg(unix)]
        cmd.command_mut()
            .arg(if probe {
                "--internal-probe"
            } else {
                "--internal-worker"
            })
            .arg(program)
            .stderr(Stdio::piped());
        // On Darwin the supervisor's private PID pipe is duplex: a busy
        // census can request cleanup before the worker is asked to reap.
        // Probes keep their normal diagnostic stderr pipe.
        #[cfg(target_os = "macos")]
        let control = if probe {
            None
        } else {
            let (host, supervisor) = std::os::unix::net::UnixStream::pair()?;
            host.set_nonblocking(true)?;
            cmd.command_mut()
                .stderr(std::os::fd::OwnedFd::from(supervisor));
            Some(tokio::net::UnixStream::from_std(host)?)
        };
        #[cfg(windows)]
        if probe {
            cmd.command_mut().stderr(Stdio::piped());
        }
        cmd.command_mut()
            .args(args)
            .env("FREEHANDS_EXE", &exe)
            .envs(login::vars().iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .env("FREEHANDS_SESSION", session)
            .env("FREEHAND_SESSION", session)
            .env("ASSISTANT_SESSION", session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // Assemble the command under the reservation's task-local writer scope,
        // but don't block polling the other jobs in this wave on process creation.
        let cancelled = stop.clone();
        let child = tokio::task::spawn_blocking(move || -> Result<_> {
            ensure!(!cancelled.is_cancelled(), "Interrupted");
            Ok(cmd.spawn()?)
        })
        .await??;
        let mut worker = Self {
            #[cfg(unix)]
            leader: 0,
            view,
            child,
            mode,
            ready: false,
            #[cfg(target_os = "macos")]
            idle: false,
            #[cfg(target_os = "macos")]
            control,
            #[cfg(windows)]
            stopped: false,
            #[cfg(windows)]
            interpreter: None,
            jobs: jobs::Jobs::new(cwd, session, exe),
        };
        #[cfg(unix)]
        if !probe {
            let leader = stop
                .run_until_cancelled(async {
                    #[cfg(target_os = "macos")]
                    let pipe = worker
                        .control
                        .as_mut()
                        .context("Missing worker supervisor")?;
                    #[cfg(not(target_os = "macos"))]
                    let pipe = worker
                        .child
                        .stderr()
                        .as_mut()
                        .context("Missing worker supervisor")?;
                    tokio::time::timeout(Duration::from_secs(5), process::leader(pipe)).await?
                })
                .await
                .context("Interrupted")
                .and_then(|result| result);
            match leader {
                Ok(pid) => worker.leader = pid,
                Err(error) => {
                    worker.shutdown().await?;
                    return Err(error);
                }
            }
        }
        if stop.is_cancelled() {
            worker.shutdown().await?;
            anyhow::bail!("Interrupted");
        }
        Ok(worker)
    }

    async fn shutdown(&mut self) -> Result<()> {
        // On Unix the request pipe doubles as the supervisor's ownership lease.
        #[cfg(target_os = "linux")]
        drop(self.child.stdin().take());
        // Darwin has no subreaper. Keep stdin open until the supervisor has
        // stopped the worker and collected direct children, even across wait()
        // (which normally closes stdin). The lease still covers host death.
        #[cfg(target_os = "macos")]
        let _lease = {
            let lease = self.child.stdin().take();
            // An idle interpreter has acknowledged completion and our last
            // census found no children. EOF can safely release its read loop.
            // Keep the lease for cancellation and failed helper checks.
            let idle = self.leader == 0 || self.idle;
            if idle {
                drop(lease);
                None
            } else {
                if let Some(pid) = self.child.id() {
                    // SAFETY: this is our unreaped supervisor and it handles SIGTERM.
                    unsafe {
                        libc::kill(pid as i32, libc::SIGTERM);
                    }
                }
                lease
            }
        };
        #[cfg(windows)]
        let pins = {
            let pins = monitor::pin_members(&*self.child);
            self.stopped = self.child.start_kill().is_ok();
            pins
        };
        let (status, jobs) = tokio::time::timeout(Duration::from_secs(5), async {
            #[cfg(target_os = "macos")]
            let wait = async {
                // A short-lived probe may already have exited by the time the
                // signal listener runs. Poll only during bounded shutdown and
                // reap the supervisor itself, not its isolated workload group.
                loop {
                    if let Some(status) = self.child.inner_mut().try_wait()? {
                        break std::io::Result::Ok(status);
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            #[cfg(windows)]
            let wait = async {
                let status = self.child.wait().await?;
                monitor::join_members(pins).await?;
                std::io::Result::Ok(status)
            };
            #[cfg(not(any(target_os = "macos", windows)))]
            let wait = self.child.wait();
            tokio::join!(wait, self.jobs.shutdown())
        })
        .await
        .map_err(|_| {
            #[cfg(target_os = "macos")]
            if let Some(pid) = self.child.id() {
                // Diagnostics only. Do not include arguments or environment.
                let pids = format!("{pid},{}", self.leader);
                let snapshot = std::process::Command::new("/bin/ps")
                    .args(["-p", &pids, "-o", "pid,ppid,pgid,state,wchan,comm"])
                    .output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
                return anyhow::anyhow!("Timed out stopping notebook processes: {snapshot:?}");
            }
            anyhow::anyhow!("Timed out stopping notebook processes")
        })?;
        status?;
        #[cfg(windows)]
        {
            self.stopped = true;
        }
        jobs.context("Stopping notebook jobs")
    }

    async fn send(&mut self, message: &Host<'_>) -> Result<()> {
        let frame = protocol::encode(message, protocol::HOST_LIMIT)?;
        self.child
            .stdin()
            .as_mut()
            .context("Missing worker input")?
            .write_all(&frame)
            .await?;
        Ok(())
    }
    async fn receive(&mut self) -> Result<Response> {
        let pipe = self
            .child
            .stdout()
            .as_mut()
            .context("Missing worker output")?;
        let size = pipe.read_u32().await.context("Reading code-mode frame")? as usize;
        ensure!(size <= protocol::WORKER_LIMIT, "Oversized code-mode frame");
        let mut data = vec![0; size];
        pipe.read_exact(&mut data).await?;
        match serde_json::from_slice(&data).context("Invalid code-mode frame")? {
            Response::Error { message } => anyhow::bail!("Worker error: {message}"),
            other => Ok(other),
        }
    }
    async fn initialize(&mut self, check_only: bool) -> Result<()> {
        self.send(&Host::Initialize {
            protocol: protocol::VERSION,
            check_only,
        })
        .await?;
        let Response::Ready {
            #[cfg(windows)]
            pid,
            #[cfg(not(windows))]
                pid: _,
            protocol,
            name,
            capabilities,
        } = self.receive().await?
        else {
            anyhow::bail!("Expected worker greeting")
        };
        ensure!(
            protocol == protocol::VERSION
                && name == self.mode.name()
                && capabilities == self.mode.capabilities(),
            "Code mode registration mismatch for {}",
            self.mode.name()
        );
        #[cfg(windows)]
        if let Some(pid) = pid
            && Some(pid) != self.child.id()
        {
            self.interpreter = Some(
                monitor::interpreter(&*self.child, pid)
                    .context("Interpreter is not in the worker job")?,
            );
        }
        self.ready = true;
        Ok(())
    }
    async fn handshake(&mut self) -> Result<()> {
        tokio::time::timeout(self.mode.startup_timeout(), self.initialize(false))
            .await
            .context("Code mode handshake timed out")?
    }

    async fn submit(
        &mut self,
        request: &Host<'_>,
        path: &Path,
        allow_spawn: Option<&CancellationToken>,
    ) -> Result<(
        i32,
        usize,
        Vec<protocol::Binding>,
        Option<protocol::TablePreview>,
    )> {
        if !self.ready {
            self.handshake().await?;
        }
        #[cfg(target_os = "macos")]
        {
            self.idle = false;
        }
        self.send(request).await?;
        // The same timeout, cancellation and monitoring cover all job calls.
        let (status, depth, bindings, table) = loop {
            match self.receive().await? {
                Response::Job { request } if self.mode.capabilities().managed_jobs => {
                    let result = self
                        .jobs
                        .handle(request, path, allow_spawn)
                        .await
                        .unwrap_or_else(|e| protocol::Reply::Error {
                            error: e.to_string(),
                        });
                    self.send(&Host::JobResult { result }).await?;
                }
                Response::Completed {
                    writes,
                    launches,
                    status,
                    depth,
                    bindings,
                    table,
                } => {
                    ensure!(
                        table.as_ref().is_none_or(protocol::TablePreview::is_valid),
                        "Invalid notebook table"
                    );
                    ensure!(
                        bindings.len() <= 512
                            && (bindings.is_empty() || self.mode.capabilities().bindings),
                        "Invalid notebook binding snapshot"
                    );
                    ensure!(
                        bindings.iter().all(|(group, name, detail)| matches!(
                            group.as_str(),
                            "Values" | "Functions" | "Types" | "Modules"
                        ) && name.len() <= 1024
                            && detail.len() <= 4096),
                        "Invalid notebook binding"
                    );
                    if !writes.empty() {
                        monitor::history::writes(path, writes);
                    }
                    if !launches.is_empty() {
                        #[cfg(unix)]
                        let pid = Some(self.leader);
                        #[cfg(windows)]
                        let pid = self.child.id();
                        monitor::history::launches(path, pid, launches);
                    }
                    break (status, depth, bindings, table);
                }
                _ => anyhow::bail!("Unexpected worker response"),
            }
        };
        // Drain foreground helpers before releasing this reservation. Reset
        // the worker only if we cannot verify cleanup.
        ensure!(
            !self.mode.is_notebook() || self.alone().await?,
            "Notebook left a subprocess running"
        );
        #[cfg(target_os = "macos")]
        {
            // Stateless workers don't receive Drain. Only release their
            // lease early if the same census proves no helpers are left.
            self.idle = self.mode.is_notebook()
                || super::writers::alone(self.leader as i32).unwrap_or(false);
        }
        Ok((status, depth, bindings, table))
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
            remaining =
                monitor::notebook_members(&*self.child, self.interpreter.as_ref(), terminate);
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
        let ack = tokio::time::timeout(Duration::from_secs(1), async {
            #[cfg(target_os = "macos")]
            {
                // The supervisor pins the interpreter PID. Only it can
                // freeze the worker and safely target detached children.
                let control = self.control.as_mut().context("Missing worker supervisor")?;
                control.write_u8(b'D').await?;
                ensure!(control.read_u8().await? == b'D', "Supervisor drain failed");
            }
            self.send(&Host::Drain).await?;
            self.receive().await
        })
        .await
        .context("Worker did not drain helpers")??;
        ensure!(
            matches!(ack, Response::Drained),
            "Invalid notebook cleanup reply"
        );
        for delay in [10, 30, 60, 150] {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            if census().await?? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

// Probes never execute cells. Their stderr is separate from both protocol
// frames and user output. Keep only the tail, but drain even a full pipe.
async fn probe<T>(mode: ToolMode, run: impl AsyncFnOnce(&mut Worker) -> Result<T>) -> Result<T> {
    let dir = tempfile::tempdir()?;
    let mut worker = Worker::spawn(
        dir.path(),
        dir.path(),
        None,
        mode,
        true,
        &CancellationToken::new(),
    )
    .await?;
    let stderr = worker
        .child
        .stderr()
        .take()
        .context("Missing probe stderr")?;
    let mut tail = Vec::new();
    let (result, cleanup) = {
        let drain = super::drain_stderr(stderr, &mut tail);
        let operation = async {
            let result = run(&mut worker).await;
            (result, worker.shutdown().await)
        };
        tokio::pin!(drain, operation);
        tokio::select! {
            _ = &mut drain => operation.await,
            outcome = &mut operation => {
                let _ = tokio::time::timeout(Duration::from_millis(200), drain).await;
                outcome
            }
        }
    };
    let diagnostics = || {
        let text =
            String::from_utf8_lossy(&tail).replace(|c: char| c.is_control() && c != '\n', " ");
        format!("Worker stderr: {}", text.trim())
    };
    match result {
        Ok(value) => {
            if !tail.is_empty() {
                cleanup.with_context(diagnostics)?;
            } else {
                cleanup?;
            }
            Ok(value)
        }
        Err(mut error) => {
            if !tail.is_empty() {
                error = error.context(diagnostics());
            }
            if let Err(e) = cleanup {
                error = error.context(format!("Worker cleanup also failed: {e:#}"));
            }
            Err(error)
        }
    }
}

// Registration precedes the first model request. No session or interpreter
// state is needed, so use a disposable supervised worker with a private cwd.
pub(super) async fn prompt(mode: ToolMode) -> Result<(String, String)> {
    probe(mode, async |worker| {
        worker
            .send(&Host::Prompt {
                protocol: protocol::VERSION,
            })
            .await?;
        let Response::Prompt {
            protocol,
            name,
            instructions,
            jobs,
        } = worker.receive().await?
        else {
            anyhow::bail!("Expected code-mode prompt")
        };
        ensure!(
            protocol == protocol::VERSION && name == mode.name(),
            "Code-mode prompt registration mismatch"
        );
        ensure!(
            !instructions.trim().is_empty() && instructions.len() + jobs.len() <= 16384,
            "Invalid code-mode prompt"
        );
        ensure!(
            jobs.is_empty() || mode.capabilities().managed_jobs,
            "Unexpected managed job instructions"
        );
        Ok((instructions, jobs))
    })
    .await
}

/// Parse an editor draft in a disposable supervised process, never the live notebook.
pub async fn check_draft(mode: ToolMode, code: &str) -> Result<Vec<protocol::Diagnostic>> {
    ensure!(
        mode.capabilities().diagnostics,
        "Draft diagnostics unsupported"
    );
    probe(mode, async |worker| {
        worker.initialize(true).await?;
        worker.send(&Host::Check { code: code.into() }).await?;
        let Response::Diagnostics { errors } = worker.receive().await? else {
            anyhow::bail!("Expected diagnostics")
        };
        ensure!(
            errors.len() <= 64
                && errors.iter().all(|e| {
                    code.get(e.start..e.end).is_some()
                        && !e.message.is_empty()
                        && e.message.len() <= 4096
                }),
            "Invalid draft diagnostics"
        );
        Ok(errors)
    })
    .await
}

/// Start a disposable worker and verify its protocol and declared capabilities.
pub async fn check_worker(mode: ToolMode) -> Result<()> {
    probe(mode, async |worker| worker.handshake().await).await?;
    if mode.capabilities().diagnostics {
        tokio::time::timeout(Duration::from_secs(10), check_draft(mode, ""))
            .await
            .context("Code mode diagnostic check timed out")??;
    }
    Ok(())
}

async fn prepare_table(table: &mut Option<protocol::TablePreview>, table_file: Option<&Path>) {
    // Only a sidecar supplied by the host can extend the wire preview.
    if let Some(grid) = table.as_mut()
        && table_file.is_none()
    {
        grid.cached_rows = 0;
    }
    // Wide rows can exhaust the wire preview before one page fits.
    // Fill that page from the host-owned cache before publishing the cell.
    if let (Some(grid), Some(path)) = (table.as_mut(), table_file)
        && grid.rows.len() < grid.cached_rows.min(protocol::PAGE_ROWS)
        && let Ok(file) = tokio::fs::File::open(path).await
    {
        use tokio::io::AsyncBufReadExt;
        let mut lines = tokio::io::BufReader::new(file.take(protocol::TABLE_BYTES as u64)).lines();
        for i in 0..grid.cached_rows.min(protocol::PAGE_ROWS) {
            let Ok(Some(line)) = lines.next_line().await else {
                break;
            };
            if i < grid.rows.len() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<Vec<Option<String>>>(&line) else {
                break;
            };
            if row.len() != grid.columns.len() {
                break;
            }
            grid.rows.push(row);
        }
    }
    if let Some(grid) = table.as_mut()
        && grid.rows.len() < grid.cached_rows.min(protocol::PAGE_ROWS)
    {
        // Missing or incomplete first page: fall back to the usable prefix.
        grid.cached_rows = 0;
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
        self.pool.finish().await;
        let state = self.state.get_mut();
        // The shell supervisor owns every background descendant of this turn.
        if let Some(mut worker) = state.worker.take_if(|w| !w.mode.is_notebook()) {
            worker.shutdown().await?;
        } else if let Some(worker) = state.worker.as_mut() {
            tokio::time::timeout(Duration::from_secs(5), worker.jobs.shutdown())
                .await
                .context("Timed out stopping notebook jobs")??;
        }
        Ok(())
    }

    pub(crate) async fn reset(&mut self) -> Result<()> {
        self.pool.finish().await;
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
        let mut overrides: Vec<_> = env
            .iter()
            .map(|(key, value)| ((*key).into(), value.to_string_lossy()))
            .collect();
        if inspect {
            overrides.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
        }
        let action = args.action.unwrap_or(protocol::Action::Eval);
        let table_file = if action == protocol::Action::Eval && args.tool().table_cache() {
            tempfile::NamedTempFile::new()
                .ok()
                .map(|f| f.into_temp_path())
                .filter(|p| p.to_str().is_some())
        } else {
            None
        };
        let request = Host::Execute {
            table_path: table_file.as_ref().and_then(|f| f.to_str()).map(Into::into),
            action,
            description: title.as_str().into(),
            code: if matches!(action, protocol::Action::Eval | protocol::Action::Inspect) {
                args.command.as_str()
            } else {
                ""
            }
            .into(),
            output: path
                .to_str()
                .context("Non-UTF8 notebook output path")?
                .into(),
            env: overrides,
        };
        // Never share the live interpreter or its view with inspections.
        let mut live;
        let mut isolated = State::default();
        // A command provider starts a fresh shell for each eval. Keep its
        // supervisor (not shell state) until finish_turn so redirected jobs
        // can run between calls. Never let work escape a peer reservation.
        // A standalone user command has no enclosing turn to drain background jobs.
        let user = path
            .file_name()
            .is_some_and(|s| s.to_string_lossy().starts_with("user-"));
        let allow_spawn = ((!user || args.tool().is_notebook())
            && matches!(args.action, Some(super::cell::Action::Eval))
            && args.editing.is_empty()
            && !super::writers::coordinated())
        .then_some(cancel);
        let shell = allow_spawn.is_some() && args.tool().turn_scoped();
        let notebook = !inspect && args.tool().is_notebook();
        let slot = if !notebook && !shell {
            &mut isolated
        } else {
            live = self.state.lock().await;
            &mut *live
        };
        ensure!(!cancel.is_cancelled(), "Interrupted");
        let duration = Duration::from_secs(args.timeout_s.unwrap_or(120));
        let deadline = tokio::time::Instant::now() + duration;
        if inspect {
            slot.worker = self
                .pool
                .take(args.tool(), cwd, session, cancel, deadline)
                .await;
            if slot.worker.is_none() {
                ensure!(!cancel.is_cancelled(), "Interrupted");
                if tokio::time::Instant::now() >= deadline {
                    return Ok(("\n[Timeout; inspect worker discarded 124]".into(), 124));
                }
            }
        }
        let fresh = slot.worker.is_none();
        // Taking ownership loses the worker on cancellation, including if
        // this future is dropped. Only a valid reply can put it back.
        let pending_reset = slot.reset;
        slot.reset = notebook;
        let mut worker = match slot.worker.take() {
            Some(worker) => {
                ensure!(
                    worker.mode == args.tool(),
                    "Cannot change a live notebook's language"
                );
                #[cfg(unix)]
                super::writers::reuse(worker.child.id().context("Notebook exited")?)?;
                worker
            }
            None => {
                // Do not abort a blocking OS spawn: signal cancellation, then join
                // it so a child created concurrently is supervised and reaped.
                let stop = cancel.child_token();
                let _guard = stop.clone().drop_guard();
                let launch = Worker::spawn(
                    cwd,
                    session,
                    notebook.then(|| self.view.clone()),
                    args.tool(),
                    false,
                    &stop,
                );
                tokio::pin!(launch);
                tokio::select! {
                    biased;
                    result = &mut launch => result?,
                    _ = tokio::time::sleep_until(deadline) => {
                        stop.cancel();
                        if let Ok(mut child) = launch.await { child.shutdown().await?; }
                        let note = if inspect { "inspect worker discarded" } else { "worker startup cancelled" };
                        return Ok((format!("\n[Timeout; {note} 124]"), 124));
                    }
                }
            }
        };
        let started = Instant::now();
        if !inspect && let Ok(mut view) = self.view.state.write() {
            Arc::make_mut(&mut view).running = Some((title.chars().take(256).collect(), started));
        }
        let _activity = (!inspect && !notebook).then(|| CommandActivity {
            view: &self.view,
            started,
        });
        let status = {
            let observe = monitor::observe(
                monitor,
                path,
                &args.command,
                &*worker.child,
                #[cfg(target_os = "macos")]
                Some(worker.leader),
                fresh,
            );
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(anyhow::anyhow!("Interrupted")),
                _ = tokio::time::sleep_until(deadline) => Err(anyhow::anyhow!("Timeout")),
                result = worker.submit(&request, path, allow_spawn) => result,
                never = observe => match never {},
            }
        };
        let (code, label, mut text) = match status {
            Ok((code, _, _, _)) if inspect => {
                worker.shutdown().await?;
                (code, "inspect".to_owned(), preview(path, 40_000).await?)
            }
            Ok((code, depth, bindings, mut table)) => {
                prepare_table(&mut table, table_file.as_deref()).await;
                let text = preview(path, 40_000).await;
                // Build the potentially large preview before taking the view lock.
                let cell = matches!(args.action, Some(super::cell::Action::Eval)).then(|| {
                    Arc::new(NotebookCell {
                        user,
                        title: title.chars().take(256).collect(),
                        code: args.command.chars().take(40_000).collect(),
                        output: text.as_ref().ok().cloned().unwrap_or_default(),
                        table_file: table
                            .as_ref()
                            .filter(|t| t.cached_rows > t.rows.len())
                            .and(table_file),
                        output_file: Some(path.to_owned()),
                        table: table.map(Arc::new),
                        failed: code != 0,
                        elapsed: started.elapsed(),
                        completed_at: Instant::now(),
                    })
                });
                // Stateless providers expose only the latest command preview.
                // Full command history lives in the journal, not an interpreter stack.
                if !notebook {
                    if let Ok(mut view) = self.view.state.write() {
                        *view = Arc::new(NotebookState {
                            cells: cell.into_iter().collect(),
                            ..Default::default()
                        });
                    }
                    if shell {
                        slot.worker = Some(worker);
                    } else {
                        worker.shutdown().await?;
                    }
                    use std::fmt::Write;
                    let mut text = text?;
                    write!(text, "\n[eval {code}]")?;
                    return Ok((text, code));
                }
                if let Ok(mut view) = self.view.state.write() {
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
                    view.reset = false;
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
                    let caps = args.tool().capabilities();
                    view.depth = if caps.stack || caps.pop {
                        depth
                    } else {
                        // Only the last cell can be an unstacked failure.
                        view.cells.len() - usize::from(view.cells.last().is_some_and(|c| c.failed))
                    };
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
                    } else if shell {
                        format!("{error}; background commands stopped")
                    } else if !notebook {
                        format!("{error}; worker discarded")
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

#[test]
fn dropped_command_clears_activity_without_a_reset() {
    let view = NotebookView::default();
    let now = Instant::now();
    Arc::make_mut(&mut view.state.write().expect("view lock")).running = Some(("echo".into(), now));
    let snapshot = view.shared_snapshot();
    drop(CommandActivity {
        view: &view,
        started: now,
    });
    assert!(snapshot.running.is_some());
    assert!(view.shared_snapshot().running.is_none());
    assert!(!view.shared_snapshot().reset);
}

#[cfg(test)]
#[test]
fn notebook_paints_share_a_snapshot_until_the_next_write() {
    let view = NotebookView::default();
    let first = view.shared_snapshot();
    assert!(Arc::ptr_eq(&first, &view.shared_snapshot()));
    Arc::make_mut(&mut view.state.write().expect("notebook view")).depth = 1;
    assert_eq!(first.depth, 0);
    assert_eq!(view.shared_snapshot().depth, 1);
    assert_eq!(view.snapshot().depth, 1);
}

#[tokio::test]
async fn no_sidecar_or_incomplete_first_page_cannot_extend_the_preview() -> Result<()> {
    let empty = tempfile::NamedTempFile::new()?;
    for path in [None, Some(empty.path())] {
        let mut table = Some(protocol::TablePreview {
            columns: vec!["x".into()],
            rows: vec![vec![Some("a".into())]],
            cached_rows: 1000,
            total_rows: 1000,
            total_columns: 1,
            ..Default::default()
        });
        prepare_table(&mut table, path).await;
        let grid = table.context("table")?;
        assert_eq!(grid.cached_rows, 0);
        assert_eq!(grid.rows.len(), 1);
    }
    Ok(())
}
