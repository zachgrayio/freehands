//! Local tool selection, execution and terminal isolation.
use anyhow::{Result, ensure};
#[cfg(unix)]
use process_wrap::tokio::ProcessSession;
use process_wrap::tokio::{CommandWrap, KillOnDrop};
#[cfg(windows)]
use process_wrap::tokio::{CreationFlags, JobObject};
pub(crate) mod cell;
pub use cell::{Cell, CellAction};
mod notebook;
pub(crate) use notebook::login::path as notebook_path;
pub use notebook::login::prepare_notebook;
pub use notebook::pool::InspectionStats;
pub use notebook::{
    InspectionState, NotebookCell, NotebookState, NotebookView, check_draft, check_worker,
};

mod plugin;
pub(crate) use plugin::AutoProviders;
pub use plugin::{PendingProvider, ToolMode, VerifiedInstall};
pub(crate) fn notebook_mcp(mode: ToolMode, exe: &str) -> String {
    format!(
        "Use {} to invoke {exe:?} mcp tools SERVER or {exe:?} mcp call SERVER TOOL JSON.",
        if mode.is_auto() {
            "a command-capable provider"
        } else {
            mode.label()
        }
    )
}
mod monitor;
pub(crate) mod writers;
pub use monitor::Running;
pub(crate) use monitor::history::track;
pub use monitor::{
    history::active_processes,
    report::{ProcessInfo, ProcessReport},
};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
/// Runner input decoded from a provider cell or an internal command.
#[non_exhaustive]
#[derive(serde::Deserialize)]
pub struct Args {
    /// Command to execute in the workspace.
    pub command: String,
    #[serde(skip)]
    pub(crate) action: Option<cell::Action>,
    #[serde(skip)]
    pub(crate) mode: Option<ToolMode>,
    /// Optional human-readable description.
    #[serde(default)]
    pub description: String,
    /// Relative workspace paths this command intends to create, modify, rename, or delete.
    /// Name individual files for deliberate writes even if Git ignores them.
    /// Omit incidental build/test artifacts and leave empty for read-only commands.
    #[serde(default)]
    pub editing: Vec<String>,
    /// The default timeout is 120 seconds.
    pub timeout_s: Option<u64>,
}
impl Args {
    /// Mode selected for this request, including external plugin IDs.
    pub fn tool(&self) -> ToolMode {
        self.mode.unwrap_or(ToolMode::command_mode())
    }
}
/// A runner controls where commands
/// execute and which transcript path is visible in that environment.
pub trait Runner: Sync {
    /// Allocate independent slots for auto mode, without starting workers.
    fn configure_auto(&mut self, _providers: &[ToolMode]) {}
    /// Reset notification for one provider, not the entire session.
    fn take_provider_reset(&self, _mode: ToolMode) -> bool {
        false
    }
    /// Maximum number of simultaneous read commands. Serial unless explicitly enabled.
    fn max_concurrency(&self) -> usize {
        1
    }
    /// Prepare for the next model response after a complete batch of tools.
    /// A zero read demand retires idle workers. Remote runners may ignore it.
    fn prepare_inspections(
        &mut self,
        _mode: ToolMode,
        _cwd: &Path,
        _session: &Path,
        _demand: usize,
        _cancel: &CancellationToken,
    ) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
    /// Stop and join outstanding work before returning control to the user.
    fn finish_turn(&mut self) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(Ok(()))
    }
    /// Report a lost notebook once, before the next full model request.
    fn take_notebook_reset(&self) -> bool {
        false
    }
    /// Optional runner-specific instructions appended to the model request.
    fn instructions(&self) -> &str {
        ""
    }
    /// Path to `transcript.json` as visible inside the runner's execution environment.
    fn transcript(&self, session: &Path) -> PathBuf {
        session.join("transcript.json")
    }
    /// Execute one command and return its bounded output preview and exit code.
    fn execute(
        &self,
        args: &Args,
        cwd: &Path,
        session: &Path,
        output: &Path,
        cancel: &CancellationToken,
    ) -> impl Future<Output = Result<(String, i32)>> + Send;
}

/// Local noninteractive runner using OS process-group isolation.
#[derive(Default)]
pub struct Local {
    max_parallel_reads: usize,
    monitor: Option<monitor::Monitor>,
    notebook: notebook::Notebook,
    auto: Vec<(ToolMode, notebook::Notebook)>,
}

impl Runner for Local {
    fn configure_auto(&mut self, providers: &[ToolMode]) {
        self.auto = providers
            .iter()
            .map(|&m| (m, notebook::Notebook::default()))
            .collect();
    }
    fn take_provider_reset(&self, mode: ToolMode) -> bool {
        self.slot(mode).take_reset()
    }
    async fn prepare_inspections(
        &mut self,
        mode: ToolMode,
        cwd: &Path,
        session: &Path,
        demand: usize,
        cancel: &CancellationToken,
    ) {
        let demand = demand.min(self.max_concurrency());
        let slot = self
            .auto
            .iter_mut()
            .find(|(m, _)| *m == mode)
            .map_or(&mut self.notebook, |(_, n)| n);
        slot.pool.prepare(mode, cwd, session, demand, cancel).await;
    }
    async fn finish_turn(&mut self) -> Result<()> {
        self.cleanup(false).await
    }
    fn take_notebook_reset(&self) -> bool {
        self.notebook.take_reset()
    }
    fn max_concurrency(&self) -> usize {
        self.max_parallel_reads.max(1)
    }
    async fn execute(
        &self,
        args: &Args,
        cwd: &Path,
        session: &Path,
        output: &Path,
        cancel: &CancellationToken,
    ) -> Result<(String, i32)> {
        self.run_with_env(args, cwd, session, output, cancel, &[])
            .await
    }
}

pub(crate) const MCP_BRIDGE: &str = "FREEHANDS_ACP_BRIDGE";

/// Noninteractive tools must not share the UI's controlling terminal. Redirecting
/// stdio alone still allows a child to access the console or open `/dev/tty`.
/// Callers opt into files or pipes and explicit environment overrides as needed.
pub(crate) fn command(program: impl AsRef<std::ffi::OsStr>) -> CommandWrap {
    let mut cmd = isolated_command(program);
    cmd.wrap(KillOnDrop);
    cmd
}

// Keep draining even after the limit: the child may need to write more before
// it can exit. The caller can also use a partial tail if cleanup times out.
async fn drain_stderr(
    mut stderr: tokio::process::ChildStderr,
    tail: &mut Vec<u8>,
) -> std::io::Result<()> {
    let mut chunk = [0; 4096];
    loop {
        let n = stderr.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        tail.drain(..(tail.len() + n).saturating_sub(8192));
        tail.extend_from_slice(&chunk[..n]);
    }
}

// A Unix job supervisor must survive the runner long enough to kill and
// reap its descendants. Its stdin lease replaces KillOnDrop.
fn isolated_command(program: impl AsRef<std::ffi::OsStr>) -> CommandWrap {
    let mut cmd = CommandWrap::with_new(program, |c| {
        c.env_remove("OPENAI_API_KEY")
            .env_remove(MCP_BRIDGE)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    });
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        // JobObject adjusts creation flags. Use its companion wrapper so the
        // console setting survives the suspended spawn and job assignment.
        cmd.wrap(CreationFlags(CREATE_NO_WINDOW)).wrap(JobObject);
    }
    #[cfg(unix)]
    cmd.wrap(ProcessSession); // setsid also creates the group used for cancellation.
    writers::attach(&mut cmd);
    cmd
}

#[cfg(test)]
async fn run(
    args: &Args,
    cwd: &Path,
    dir: &Path,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(String, i32)> {
    Local::default()
        .run_with_env(args, cwd, dir, path, cancel, &[])
        .await
}

impl Local {
    pub(crate) fn slot(&self, mode: ToolMode) -> &notebook::Notebook {
        self.auto
            .iter()
            .find(|(m, _)| *m == mode)
            .map_or(&self.notebook, |(_, n)| n)
    }
    // Slot identity, live bindings and per-provider caches survive reordering.
    // Only retire disabled workers, and never abandon the others on an error.
    pub(crate) async fn reload_auto(&mut self, providers: &[ToolMode]) -> Result<()> {
        let removed = self.auto.iter_mut().filter(|(m, _)| !providers.contains(m));
        let results = futures_util::future::join_all(removed.map(|(_, slot)| slot.reset())).await;
        for result in results {
            result?;
        }
        self.auto.retain(|(m, _)| providers.contains(m));
        for &mode in providers {
            if !self.auto.iter().any(|(m, _)| *m == mode) {
                self.auto.push((mode, notebook::Notebook::default()));
            }
        }
        Ok(())
    }
    pub(crate) async fn reset(&mut self) -> Result<()> {
        self.cleanup(true).await
    }
    async fn cleanup(&mut self, reset: bool) -> Result<()> {
        // Drain every runtime even if another fails to shut down.
        let slots = std::iter::once(&mut self.notebook).chain(self.auto.iter_mut().map(|(_, n)| n));
        let results = futures_util::future::join_all(slots.map(|slot| async move {
            if reset {
                slot.reset().await
            } else {
                slot.finish_turn().await
            }
        }))
        .await;
        let mut errors = results.into_iter().filter_map(Result::err);
        let Some(mut error) = errors.next() else {
            return Ok(());
        };
        for other in errors {
            error = error.context(format!("Additional shutdown error: {other:#}"));
        }
        Err(error)
    }
    /// Create a local runner with the specified independent read concurrency.
    pub fn new(max_parallel_reads: usize) -> Self {
        Self {
            max_parallel_reads,
            ..Self::default()
        }
    }
    /// Wait for currently requested speculative startups to settle.
    pub async fn wait_for_inspectors(&self) {
        self.notebook.pool.wait_for_startup().await;
        for (_, slot) in &self.auto {
            slot.pool.wait_for_startup().await;
        }
    }
    /// Snapshot this turn's speculative inspector activity.
    pub fn inspection_stats(&self) -> InspectionStats {
        let mut total = self.notebook.pool.stats();
        for (_, slot) in &self.auto {
            let stats = slot.pool.stats();
            total.ready += stats.ready;
            total.pending += stats.pending;
            total.launched += stats.launched;
        }
        total
    }
    pub(crate) fn watch_process(&mut self) -> watch::Receiver<Option<Running>> {
        // Direct execution also subscribes for history. Do not disconnect
        // the composer that is already listening for live samples.
        if let Some(monitor) = &self.monitor {
            return monitor.subscribe();
        }
        let (tx, rx) = watch::channel(None);
        self.monitor = Some(monitor::Monitor::new(tx));
        rx
    }

    pub(crate) async fn run_with_env(
        &self,
        args: &Args,
        cwd: &Path,
        dir: &Path,
        path: &Path,
        cancel: &CancellationToken,
        env: &[(&str, &std::ffi::OsStr)],
    ) -> Result<(String, i32)> {
        let secs = args.timeout_s.unwrap_or(120);
        ensure!((1..=86400).contains(&secs), "Invalid timeout");
        ensure!(!cancel.is_cancelled(), "Interrupted");
        let slot = self.slot(args.tool());
        let inspection = matches!(args.action, Some(cell::Action::Inspect))
            .then(|| slot.view.begin_inspection());
        let result = slot
            .run(self.monitor.as_ref(), args, cwd, dir, path, cancel, env)
            .await;
        if let Some(inspection) = inspection {
            inspection.finish(args, &result);
        }
        result
    }
}

// Keep both ends without reading an arbitrarily large file into memory.
async fn preview(path: &Path, limit: usize) -> Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let bytes = file.metadata().await?.len();
    let bound = limit * 4;
    let mut buf = vec![];
    (&mut file).take(bound as u64).read_to_end(&mut buf).await?;
    use std::fmt::Write;
    if bytes > bound as u64
        && let Err(error) = std::str::from_utf8(&buf)
        && error.error_len().is_none()
    {
        buf.truncate(error.valid_up_to());
    }
    let head = String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let mut end = Vec::new();
    let tail;
    let (last, omitted) = if bytes > bound as u64 {
        file.seek(std::io::SeekFrom::End(-((bound / 2) as i64)))
            .await?;
        file.take((bound / 2) as u64).read_to_end(&mut end).await?;
        let offset = end
            .iter()
            .take(3)
            .take_while(|b| **b & 0xc0 == 0x80)
            .count();
        tail = String::from_utf8_lossy(&end[offset..]);
        (tail.as_ref(), String::from("middle"))
    } else {
        let count = head.chars().count();
        if count <= limit {
            return Ok(head);
        }
        (head.as_str(), format!("{} chars", count - limit))
    };
    let cut = head
        .char_indices()
        .nth(limit / 2)
        .map_or(head.len(), |(i, _)| i);
    let start = last
        .char_indices()
        .rev()
        .nth(limit - limit / 2 - 1)
        .map_or(0, |(i, _)| i);
    let mut text = String::with_capacity(cut + last.len() - start + 128);
    writeln!(
        text,
        "{}\n[{omitted} truncated; full output: {}]",
        &head[..cut],
        path.display()
    )?;
    text.push_str(&last[start..]);
    Ok(text)
}

#[cfg(test)]
mod tests;
