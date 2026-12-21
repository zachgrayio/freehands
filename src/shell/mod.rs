//! Local tool selection, execution and terminal isolation.
use anyhow::{Context, Result, ensure};
#[cfg(unix)]
use process_wrap::tokio::ProcessSession;
use process_wrap::tokio::{CommandWrap, KillOnDrop};
#[cfg(windows)]
use process_wrap::tokio::{CreationFlags, JobObject};
pub(crate) mod cell;
pub use cell::Cell;
mod notebook;
pub(crate) use notebook::login::path as notebook_path;
pub use notebook::login::prepare_notebook;
pub use notebook::{NotebookCell, NotebookState, NotebookView};

/// The model sees exactly one tool, selected at launch.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    clap::ValueEnum,
    serde::Deserialize,
    serde::Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ToolMode {
    /// Run each command in its own shell.
    Bash,
    /// Submit OCaml phrases directly to a persistent notebook.
    Ocaml,
}
pub(crate) fn notebook_mcp(exe: &str) -> String {
    format!(
        r#"Use `run {exe:?} ["mcp"; "tools"; server]` or `run {exe:?} ["mcp"; "call"; server; tool; json]`."#
    )
}
mod classify;
pub(crate) use classify::is_parallel_read_safe;
mod launcher;
mod monitor;
pub(crate) mod writers;
pub use monitor::Running;
pub use monitor::history::active_processes;
pub(crate) use monitor::history::track;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
/// Shared execution request. Bash arguments decode directly; notebook cells are validated separately.
#[non_exhaustive]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Args {
    /// Shell command string executed via Bash.
    pub command: String,
    #[serde(skip)]
    pub(crate) action: Option<cell::Action>,
    /// Optional human-readable description.
    #[serde(default)]
    #[schemars(
        default,
        skip_serializing_if = "String::is_empty",
        description = include_str!("description.txt").trim_end()
    )]
    pub description: String,
    /// Relative workspace paths this command intends to create, modify, rename, or delete.
    /// Name individual files for deliberate writes even if Git ignores them.
    /// Omit incidental build/test artifacts and leave empty for read-only commands.
    #[serde(default)]
    #[schemars(default, skip_serializing_if = "Vec::is_empty")]
    pub editing: Vec<String>,
    /// The default timeout is 120 seconds.
    #[schemars(
        with = "u64",
        default,
        skip_serializing_if = "Option::is_none",
        range(min = 1, max = 86400)
    )]
    pub timeout_s: Option<u64>,
}
impl Args {
    pub(crate) fn tool(&self) -> ToolMode {
        if self.action.is_some() {
            ToolMode::Ocaml
        } else {
            ToolMode::Bash
        }
    }
}
/// The model always sees one tool. A runner controls where commands
/// execute and which transcript path is visible in that environment.
pub trait Runner: Sync {
    /// Maximum number of simultaneous read commands. Serial unless explicitly enabled.
    fn max_concurrency(&self) -> usize {
        1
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
    executable: tokio::sync::RwLock<Option<launcher::Bash>>,
    max_parallel_reads: usize,
    monitor: Option<monitor::Monitor>,
    pub(crate) notebook: notebook::Notebook,
}

impl Runner for Local {
    async fn finish_turn(&mut self) -> Result<()> {
        self.notebook.finish_turn().await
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

fn is_wsl_stub(path: &Path) -> bool {
    let path = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace(char::from(92), "/");
    path.ends_with("/system32/bash.exe") || path.ends_with("/windowsapps/bash.exe")
}
fn bash() -> Result<PathBuf> {
    #[cfg(windows)]
    if let Ok(git) = which::which("git")
        && let Some(root) = git.parent().and_then(Path::parent)
    {
        let p = root.join("bin/bash.exe");
        if p.is_file() {
            return Ok(p);
        }
    }
    let path = which::which("bash").context("Install bash or Git Bash")?;
    ensure!(
        !cfg!(windows) || !is_wsl_stub(&path),
        "Set FREEHANDS_BASH to the Git Bash executable"
    );
    Ok(path)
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

// A library embedder's executable need not implement the private command
// protocol. Only the CLI registers itself, before serving any sessions.
#[cfg(unix)]
static SUPERVISOR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
#[cfg(unix)]
#[doc(hidden)]
pub fn register_supervisor() -> Result<()> {
    let _ = SUPERVISOR.set(std::env::current_exe()?);
    Ok(())
}

impl Local {
    pub(crate) fn new(max_parallel_reads: usize) -> Self {
        Self {
            max_parallel_reads,
            ..Self::default()
        }
    }
    pub(crate) fn watch_process(&mut self) -> watch::Receiver<Option<Running>> {
        let (tx, rx) = watch::channel(None);
        self.monitor = Some(monitor::Monitor::new(tx));
        rx
    }

    // PATH discovery is pinned per runner, not per process. Explicit overrides
    // always win. Never cache a failed lookup or retry a submitted command.
    async fn executable(&self) -> Result<launcher::Bash> {
        if let Some(path) = std::env::var_os("FREEHANDS_BASH").filter(|v| !v.is_empty()) {
            return Ok(launcher::Bash::literal(path.into()));
        }
        let cached = self.executable.read().await.clone();
        if let Some(path) = &cached
            && tokio::fs::try_exists(&path.path).await?
        {
            return Ok(path.clone());
        }
        // Serialize initial discovery, never process creation or execution.
        let mut slot = self.executable.write().await;
        if let Some(path) = slot.as_ref()
            && cached.as_ref().is_none_or(|old| old.path != path.path)
        {
            return Ok(path.clone());
        }
        *slot = None;
        let path = tokio::task::spawn_blocking(launcher::Bash::discover).await??;
        if path.path.is_absolute() {
            *slot = Some(path.clone());
        }
        Ok(path)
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
        if args.action.is_some() {
            return self
                .notebook
                .run(self.monitor.as_ref(), args, cwd, dir, path, cancel, env)
                .await;
        }
        let executable = self.executable().await?;
        let file = tokio::fs::File::create(path).await?.into_std().await;
        let direct = |file: std::fs::File| -> Result<CommandWrap> {
            let mut cmd = executable.command();
            cmd.command_mut().stdout(file.try_clone()?).stderr(file);
            Ok(cmd)
        };
        #[cfg(unix)]
        let supervisor = SUPERVISOR.get();
        #[cfg(unix)]
        let mut cmd = match supervisor {
            Some(exe) => notebook::process::command(exe, &executable.path, secs, file)?,
            None => direct(file)?,
        };
        #[cfg(windows)]
        let mut cmd = direct(file)?;
        let shell = cmd.command_mut();
        if is_parallel_read_safe(&args.command) {
            shell.env("GIT_OPTIONAL_LOCKS", "0");
        }
        shell.arg(if cfg!(windows) { "-c" } else { "-lc" });
        // Check for rg after login files set PATH. Failure to locate our own
        // executable should never prevent an unrelated Bash command running.
        if let Ok(exe) = std::env::current_exe() {
            let init = include_str!("../../ocaml/rg.bash");
            shell
                .env("FREEHANDS_EXE", exe)
                .arg(format!("{init}{}", args.command));
        } else {
            shell.arg(&args.command);
        }
        shell
            .current_dir(cwd)
            .env("FREEHANDS_SESSION", dir)
            .env("FREEHAND_SESSION", dir) // Commands in imported transcripts.
            .env("ASSISTANT_SESSION", dir)
            .envs(env.iter().copied());
        #[cfg(unix)]
        if supervisor.is_some() {
            let (code, label) = notebook::process::foreground(
                cmd,
                self.monitor.as_ref(),
                path,
                &args.command,
                cancel,
                secs,
            )
            .await?;
            return command_output(path, code, label).await;
        }
        let stop = cancel.clone();
        let mut child = tokio::task::spawn_blocking(move || -> Result<_> {
            ensure!(!stop.is_cancelled(), "Interrupted");
            Ok(cmd.spawn()?)
        })
        .await??;
        let status = {
            let sample = monitor::observe(
                self.monitor.as_ref(),
                path,
                &args.command,
                &*child,
                #[cfg(unix)]
                None,
                true,
            );
            tokio::select! {
                // The wrapper waits for the entire group. A compiler cache or other
                // background helper may outlive a successful foreground command.
                r = child.inner_mut().wait() => Some(r?),
                _ = cancel.cancelled() => None,
                _ = tokio::time::sleep(Duration::from_secs(secs)) => None,
                never = sample => match never {},
            }
        };
        // Keep the leader's status but drain helpers before verification,
        // including on normal exit. Racing process exit is already success.
        if let Err(e) = child.start_kill() {
            #[cfg(unix)]
            if e.raw_os_error() != Some(libc::ESRCH) {
                return Err(e.into());
            }
            #[cfg(windows)]
            return Err(e.into());
        }
        tokio::time::timeout(Duration::from_secs(5), child.wait()).await??;
        let (code, label) = if let Some(s) = status {
            (s.code().unwrap_or(-1), "exit")
        } else {
            (
                124,
                if cancel.is_cancelled() {
                    "interrupted"
                } else {
                    "timeout"
                },
            )
        };
        command_output(path, code, label).await
    }
}

async fn command_output(path: &Path, code: i32, label: &str) -> Result<(String, i32)> {
    let mut out = preview(path, 40_000).await?;
    use std::fmt::Write;
    write!(out, "\n[{label} {code}]")?;
    Ok((out, code))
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
