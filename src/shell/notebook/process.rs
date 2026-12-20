//! Native containment for a managed command. Only the foreground
//! notebook speaks OCaml RPC; a job has its own lifetime and output file.
use super::super::monitor;
use anyhow::{Context, Result};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use std::{fs::File, path::Path, time::Duration};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
pub(super) fn command(_: &Path, program: &str, _: u64, file: File) -> Result<CommandWrap> {
    // process-wrap creates the leader suspended, assigns it to the
    // kill-on-close Job Object and only then resumes it.
    let mut cmd = super::command(program);
    cmd.command_mut().stderr(file.try_clone()?).stdout(file);
    Ok(cmd)
}

#[cfg(unix)]
pub(in crate::shell) fn command(
    exe: &Path,
    program: impl AsRef<std::ffi::OsStr>,
    timeout_s: u64,
    file: File,
) -> Result<CommandWrap> {
    use std::process::Stdio;
    let mut cmd = super::super::isolated_command(exe);
    cmd.command_mut()
        .arg("--internal-job")
        .arg(timeout_s.to_string())
        .arg(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(file);
    Ok(cmd)
}

struct Group {
    child: Box<dyn ChildWrapper>,
    totals: Option<monitor::Totals>,
    // Tokio closes child.stdin on wait. Own it separately so waiting does
    // not cancel the command. Dropping this lease never kills the reaper.
    #[cfg(unix)]
    lease: Option<tokio::process::ChildStdin>,
}

#[cfg(unix)]
pub(super) async fn leader(reply: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<u32> {
    use tokio::io::AsyncReadExt;
    let pid = reply.read_u32().await.context("Starting supervisor")?;
    if pid == 0 {
        return Err(std::io::Error::from_raw_os_error(reply.read_i32().await?).into());
    }
    anyhow::ensure!(pid <= i32::MAX as u32, "Invalid supervisor PID");
    Ok(pid)
}

impl Group {
    fn launch(mut cmd: CommandWrap, stop: CancellationToken) -> Result<Option<Self>> {
        if stop.is_cancelled() {
            return Ok(None);
        }
        let child = cmd.spawn()?;
        #[cfg(unix)]
        let mut child = child;
        Ok(Some(Self {
            #[cfg(unix)]
            lease: child.stdin().take(),
            child,
            totals: None,
        }))
    }

    #[cfg(unix)]
    async fn leader(&mut self) -> Result<u32> {
        leader(
            self.child
                .stdout()
                .as_mut()
                .context("Missing job supervisor")?,
        )
        .await
    }

    #[cfg(unix)]
    async fn start(&mut self, stop: &CancellationToken) -> Result<Option<u32>> {
        let result = tokio::select! {
            biased;
            _ = stop.cancelled() => None,
            result = self.leader() => Some(result),
        };
        if let Some(Ok(pid)) = result {
            return Ok(Some(pid));
        }
        drop(self.lease.take());
        let status = self.child.inner_mut().wait().await?;
        anyhow::ensure!(status.success(), "Command supervisor failed: {status}");
        match result {
            Some(Err(e)) if !stop.is_cancelled() => Err(e),
            _ => Ok(None),
        }
    }

    #[cfg(unix)]
    async fn wait(
        &mut self,
        stop: &CancellationToken,
        timeout_s: u64,
    ) -> Result<(i32, &'static str)> {
        use tokio::io::AsyncReadExt;
        // The independent supervisor enforces the deadline even when the
        // executor is idle. Always join it on cancellation, not just the leader.
        let status = tokio::select! {
            status = self.child.inner_mut().wait() => status?,
            _ = stop.cancelled() => {
                drop(self.lease.take());
                self.child.inner_mut().wait().await?
            }
            _ = tokio::time::sleep(Duration::from_secs(timeout_s + 5)) => {
                anyhow::bail!("Job supervisor exceeded cleanup deadline")
            }
        };
        if !status.success() {
            let mut details = String::new();
            if let Some(pipe) = self.child.stdout().as_mut() {
                let _ = pipe.take(1024).read_to_string(&mut details).await;
            }
            anyhow::bail!("Job supervisor failed ({status}): {}", details.trim());
        }
        let reply = self.child.stdout().as_mut().context("Missing job status")?;
        let code = reply.read_i32().await?;
        let timed_out = reply.read_u8().await? != 0;
        self.totals = Some(monitor::Totals {
            cpu_seconds: reply.read_f64().await?,
            peak_bytes: reply.read_u64().await?,
        });
        Ok(if stop.is_cancelled() {
            (124, "cancelled")
        } else if timed_out {
            (124, "timeout")
        } else {
            (code, "exit")
        })
    }

    #[cfg(windows)]
    async fn wait(
        &mut self,
        stop: &CancellationToken,
        timeout_s: u64,
    ) -> Result<(i32, &'static str)> {
        let result = tokio::select! {
            status = self.child.inner_mut().wait() => (status?.code().unwrap_or(-1), "exit"),
            _ = tokio::time::sleep(Duration::from_secs(timeout_s)) => (124, "timeout"),
            _ = stop.cancelled() => (124, "cancelled"),
        };
        // Also stop helpers left behind after a successful leader. Wait on
        // the Job Object, not just the leader's process handle.
        self.child.start_kill()?;
        self.child.wait().await?;
        self.totals = monitor::totals(&*self.child);
        Ok(result)
    }
}

#[cfg(unix)]
pub(in crate::shell) async fn foreground(
    cmd: CommandWrap,
    monitor: Option<&monitor::Monitor>,
    path: &Path,
    command: &str,
    stop: &CancellationToken,
    seconds: u64,
) -> Result<(i32, &'static str)> {
    let cancel = stop.clone();
    let Some(mut group) = tokio::task::spawn_blocking(move || Group::launch(cmd, cancel)).await??
    else {
        return Ok((124, "interrupted"));
    };
    let Some(leader) = group.start(stop).await? else {
        return Ok((124, "interrupted"));
    };
    let sample = monitor::observe(monitor, path, command, &*group.child, Some(leader), true);
    tokio::select! {
        result = group.wait(stop, seconds) => result.map(|(code, label)| {
            (code, if label == "cancelled" { "interrupted" } else { label })
        }),
        never = sample => match never {},
    }
}

pub(super) struct Launch {
    pub cmd: CommandWrap,
    pub id: u64,
    pub program: String,
    pub timeout_s: u64,
    pub log: Option<crate::session::EventLog>,
}
impl Launch {
    pub async fn run(
        self,
        output: &Path,
        stop: CancellationToken,
        ready: oneshot::Sender<()>,
    ) -> Result<i32> {
        let cancel = stop.clone();
        let Some(mut group) =
            tokio::task::spawn_blocking(move || Group::launch(self.cmd, cancel)).await??
        else {
            return Ok(124);
        };
        #[cfg(unix)]
        let Some(leader) = group.start(&stop).await? else {
            return Ok(124);
        };
        #[cfg(windows)]
        let leader = group.child.id().context("Missing job leader")?;
        // Do not log argument vectors; they can include credentials.
        let label = format!("OCaml job {} · {}", self.id, self.program);
        let tracking = monitor::history::track(output, &label, self.log);
        if ready.send(()).is_err() {
            stop.cancel();
        }
        let result = {
            let sample = monitor::background(output, &*group.child, leader);
            tokio::select! {
                result = group.wait(&stop, self.timeout_s) => result,
                never = sample => match never {},
            }
        };
        let (code, reason) = result.as_ref().copied().unwrap_or((-1, "error"));
        tracking
            .finish_background(self.id, code, reason, group.totals)
            .await;
        result.map(|(code, _)| code)
    }
}
