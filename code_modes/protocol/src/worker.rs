//! Helpers shared by native executable providers, never the host process.
use crate::{self as wire, Host, Reply, Request, Worker};
use anyhow::{Context, Result, bail, ensure};
use memchr::{memchr_iter, memmem::Finder, memrchr};
use std::io;

mod batch;
pub use batch::{
    OUTPUT_LIMIT, TEXT_LIMIT, capture_pipe, parallel, parallel_capture, read_lines, read_many,
    read_text, run,
};

static WRITES: std::sync::LazyLock<std::sync::Mutex<wire::WriteLog>> =
    std::sync::LazyLock::new(Default::default);

/// Note successful prelude writes, even when a later expression fails.
/// Nothing in the diagnostic path should change a write's result.
pub fn write_text(path: &str, text: &str) -> io::Result<()> {
    std::fs::write(path, text)?;
    // The host also needs the cell-local report when audit logging is off.
    if let Ok(mut log) = WRITES.lock() {
        if log.paths.len() == 32 {
            log.truncated = true;
        } else if let Some(p) = std::fs::canonicalize(path)
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .filter(|p| p.len() <= 4096)
        {
            #[cfg(windows)]
            let p = if let Some(unc) = p.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{unc}")
            } else if let Some(local) = p.strip_prefix(r"\\?\") {
                local.to_owned()
            } else {
                p
            };
            log.paths.push(p);
            log.fingerprints
                .push(wire::WriteLog::fingerprint(text.as_bytes()));
        } else {
            log.truncated = true;
        }
    }
    Ok(())
}

pub fn take_writes() -> wire::WriteLog {
    WRITES
        .lock()
        .map(|mut log| std::mem::take(&mut *log))
        .unwrap_or_default()
}

// Each worker serves one cell at a time. Parallel helpers share this bounded
// list and the main loop drains it once when emitting the cell's completion.
static LAUNCHES: std::sync::Mutex<Vec<wire::Launch>> = std::sync::Mutex::new(Vec::new());

/// Spawn a foreground helper and record a display-only preview on success.
pub fn launch(cmd: &mut std::process::Command) -> io::Result<std::process::Child> {
    let child = cmd.spawn()?;
    let Ok(mut records) = LAUNCHES.lock() else {
        return Ok(child);
    };
    if records.len() < 64 {
        let program = cmd.get_program().to_string_lossy();
        let mut command = String::new();
        for arg in std::iter::once(cmd.get_program()).chain(cmd.get_args()) {
            let arg = arg.to_string_lossy();
            let arg = arg.strip_prefix(rg_bash()).unwrap_or(&arg);
            if command.len().saturating_add(arg.len()) > 2048 {
                command.clear();
                break;
            }
            if !command.is_empty() {
                command.push(' ');
            }
            if arg.is_empty() || arg.contains(char::is_whitespace) || arg.contains('"') {
                command.push_str(&format!("{arg:?}"));
            } else {
                command.push_str(arg);
            }
        }
        if command.len() > 2048 {
            command.clear();
        }
        records.push(wire::Launch {
            pid: child.id(),
            program: program.chars().take(256).collect(),
            command,
        });
    }
    Ok(child)
}

/// Drain this cell’s foreground launches for the completion frame.
pub fn take_launches() -> Vec<wire::Launch> {
    LAUNCHES
        .lock()
        .map(|mut records| std::mem::take(&mut *records))
        .unwrap_or_default()
}

const RG_BASH: &str = include_str!("../rg.bash");
static LOCAL_RG: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();

/// Opt in only for a worker that implements its own `rg` subcommand.
/// Keep FREEHANDS_EXE pointing to the actual host in all child processes.
pub fn use_local_rg() -> Result<()> {
    let exe = std::env::current_exe()?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("Worker path is not UTF-8"))?;
    let quoted = format!("'{}'", exe.replace('\'', "'\\''"));
    let script = RG_BASH.replace("\"$FREEHANDS_EXE\"", &quoted);
    let _ = LOCAL_RG.set((exe, script));
    Ok(())
}

fn rg_bash() -> &'static str {
    LOCAL_RG
        .get()
        .map_or(RG_BASH, |(_, script)| script.as_str())
}

// Resolve both foreground commands and host-owned jobs the same way. Bash
// must check its own PATH after startup files, not the worker's PATH.
pub fn resolve(program: &str, mut args: Vec<String>) -> Result<(String, Vec<String>)> {
    if program == "rg" {
        if which::which(program).is_err() {
            args.insert(0, "rg".into());
            if let Some((exe, _)) = LOCAL_RG.get() {
                return Ok((exe.clone(), args));
            }
            return Ok((
                std::env::var("FREEHANDS_EXE").context("Missing Freehands path")?,
                args,
            ));
        }
        args.insert(0, "--no-require-git".into());
    }
    if let [flag, script, ..] = args.as_mut_slice()
        && matches!(flag.as_str(), "-c" | "-lc" | "-cl")
        && std::path::Path::new(program).file_name().is_some_and(|s| {
            s == "bash"
                || cfg!(windows)
                    && (s.eq_ignore_ascii_case("bash.exe") || s.eq_ignore_ascii_case("bash"))
        })
    {
        script.insert_str(0, rg_bash());
    }
    Ok((program.into(), args))
}

/// Synchronous, typed access to jobs owned by the host. Most workers use
/// `jobs()`; workers that redirect stdio supply their private protocol pipes.
pub struct JobClient<R, W> {
    input: R,
    output: W,
}

pub fn jobs() -> JobClient<impl io::Read, impl io::Write> {
    JobClient::new(io::stdin().lock(), io::stdout().lock())
}

/// Low-level stdio exchange for providers using the wire types directly.
pub fn job(request: Request) -> Result<Reply> {
    jobs().request(request)
}

impl<R: io::Read, W: io::Write> JobClient<R, W> {
    pub fn new(input: R, output: W) -> Self {
        Self { input, output }
    }

    fn request(&mut self, request: Request) -> Result<Reply> {
        wire::send(&mut self.output, &Worker::Job { request })?;
        let mut buf = Vec::new();
        ensure!(wire::receive(&mut self.input, &mut buf)?, "Host closed");
        match serde_json::from_slice(&buf)? {
            Host::JobResult {
                result: Reply::Error { error },
            } => bail!("{error}"),
            Host::JobResult { result } => Ok(result),
            _ => bail!("Expected job result"),
        }
    }

    pub fn spawn(&mut self, program: &str, args: Vec<String>, timeout_s: u64) -> Result<u64> {
        let (program, args) = resolve(program, args)?;
        match self.request(Request::Spawn {
            program,
            args,
            timeout_s,
        })? {
            Reply::Spawned(id) => Ok(id),
            _ => bail!("Expected job ID"),
        }
    }

    pub fn poll(&mut self, id: u64) -> Result<bool> {
        match self.request(Request::Poll { id })? {
            Reply::Finished(done) => Ok(done),
            _ => bail!("Expected job status"),
        }
    }

    pub fn wait(&mut self, id: u64) -> Result<(i32, String)> {
        match self.request(Request::Await { id })? {
            Reply::Collected { code, output } => Ok((code, output)),
            _ => bail!("Expected job output"),
        }
    }

    pub fn cancel(&mut self, id: u64) -> Result<()> {
        match self.request(Request::Cancel { id })? {
            Reply::Cancelled => Ok(()),
            _ => bail!("Expected cancellation"),
        }
    }
}

pub fn count_matches(text: &str, pattern: &str) -> anyhow::Result<i64> {
    ensure!(!pattern.is_empty(), "count_matches: empty pattern");
    let count = match pattern.as_bytes() {
        [byte] => memchr_iter(*byte, text.as_bytes()).count(),
        needle => Finder::new(needle).find_iter(text.as_bytes()).count(),
    };
    Ok(count as i64)
}
pub fn replace_once(text: &str, pattern: &str, replacement: &str) -> anyhow::Result<String> {
    ensure!(!pattern.is_empty(), "replace_once: empty pattern");
    let preview = || {
        let short = &pattern[..pattern.floor_char_boundary(80)];
        let suffix = if short.len() < pattern.len() {
            "..."
        } else {
            ""
        };
        format!("{short:?}{suffix}")
    };
    let finder = Finder::new(pattern);
    let Some(first) = finder.find(text.as_bytes()) else {
        bail!("replace_once: no match for {}", preview());
    };
    // Restart one character after the first start, not after the match.
    let next = text.ceil_char_boundary(first + 1);
    if let Some(delta) = finder.find(&text.as_bytes()[next..]) {
        let position = |offset| {
            let prefix = &text.as_bytes()[..offset];
            let line = memchr_iter(b'\n', prefix).count() + 1;
            let byte = offset + 1 - memrchr(b'\n', prefix).map_or(0, |i| i + 1);
            format!("{line}:{byte}")
        };
        bail!(
            "replace_once: multiple matches (first two at {} and {}, line:byte) for {}",
            position(first),
            position(next + delta),
            preview()
        );
    }
    let mut edited = String::with_capacity(text.len() - pattern.len() + replacement.len());
    edited.push_str(&text[..first]);
    edited.push_str(replacement);
    edited.push_str(&text[first + pattern.len()..]);
    Ok(edited)
}

// Group signals miss helpers that changed process group or session. Only
// use procfs for discovery: pin each candidate, then ask the kernel if
// that exact process is our child. Never fall back to kill(numeric_pid).
#[cfg(target_os = "linux")]
fn signal_helpers(signal: i32) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return;
    };
    for task in tasks.flatten() {
        let Ok(children) = std::fs::read_to_string(task.path().join("children")) else {
            continue;
        };
        for pid in children
            .split_ascii_whitespace()
            .filter_map(|s| s.parse::<i32>().ok())
        {
            // SAFETY: pidfd_open returns a fresh owned descriptor on success.
            // waitid writes to local storage and WNOWAIT leaves reaping to
            // drain_helpers. Errors (including older kernels) leave the
            // normal timeout and supervisor teardown in force.
            unsafe {
                if signal == libc::SIGTERM && libc::getpgid(pid) == libc::getpgrp() {
                    continue;
                }
                let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0);
                if fd < 0 {
                    continue;
                }
                let fd = OwnedFd::from_raw_fd(fd as i32);
                let mut info: libc::siginfo_t = std::mem::zeroed();
                if libc::waitid(
                    libc::P_PIDFD,
                    fd.as_raw_fd() as _,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                ) == 0
                    && info.si_pid() == 0
                {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        fd.as_raw_fd(),
                        signal,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
            }
        }
    }
}

// Only the idle worker may reap its adopted descendants. The host
// verifies the census again and tears down the worker on any failure.
#[cfg(unix)]
pub fn drain_helpers() -> Result<()> {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    // SAFETY: this disposable interpreter is idle between cells. Signal only
    // our own private session's group, never the parent or another session.
    unsafe {
        let pid = libc::getpid();
        ensure!(
            pid > 1 && libc::getsid(0) == pid && libc::getpgrp() == pid,
            "Worker is not isolated"
        );
        let prev = libc::signal(libc::SIGTERM, libc::SIG_IGN);
        ensure!(prev != libc::SIG_ERR, "Cannot protect interpreter");
        let sent = libc::kill(-pid, libc::SIGTERM);
        let restored = libc::signal(libc::SIGTERM, prev);
        ensure!(
            sent == 0 && restored != libc::SIG_ERR,
            "Cannot drain helper processes"
        );
    }
    // Charge the force/reap phase from the first actual escalation. A
    // descheduled interpreter can otherwise miss the entire SIGKILL window.
    // The host still bounds the complete handshake and verifies the census.
    #[cfg(target_os = "linux")]
    let mut forced = None;
    #[cfg(target_os = "linux")]
    let grace = Instant::now() + Duration::from_millis(150);
    #[cfg(not(target_os = "linux"))]
    let until = Instant::now() + Duration::from_millis(250);
    #[cfg(target_os = "linux")]
    signal_helpers(libc::SIGTERM);
    loop {
        // SAFETY: no command is in flight. No status is requested or read.
        let child = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if child < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ECHILD) {
                return Ok(());
            }
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e.into());
            }
        }
        #[cfg(not(target_os = "linux"))]
        ensure!(Instant::now() < until, "Worker helper did not exit");
        if child == 0 {
            #[cfg(target_os = "linux")]
            if Instant::now() >= grace {
                // Recheck newly adopted children until waitpid says ECHILD.
                if let Some(until) = forced {
                    ensure!(Instant::now() < until, "Worker helper did not exit");
                }
                signal_helpers(libc::SIGKILL);
                forced.get_or_insert_with(|| Instant::now() + Duration::from_millis(100));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_client_rejects_mismatched_replies_and_preserves_host_errors() -> Result<()> {
        let mut replies = Vec::new();
        for result in [
            Reply::Finished(true),
            Reply::Error {
                error: "Unknown or collected job".into(),
            },
            Reply::Cancelled,
        ] {
            replies.extend(wire::encode(&Host::JobResult { result }, wire::HOST_LIMIT)?);
        }
        let mut client = JobClient::new(replies.as_slice(), io::sink());
        assert_eq!(
            client
                .wait(7)
                .expect_err("boolean instead of output")
                .to_string(),
            "Expected job output"
        );
        assert_eq!(
            client.poll(7).expect_err("host rejected poll").to_string(),
            "Unknown or collected job"
        );
        client.cancel(8)?;
        Ok(())
    }

    #[test]
    fn literal_search_preserves_utf8_overlap_and_byte_positions() -> Result<()> {
        assert_eq!(count_matches("πππ", "ππ")?, 1);
        assert_eq!(count_matches("a\nb\n", "\n")?, 2);
        assert_eq!(replace_once("aπb", "π", "🦀")?, "a🦀b");
        let err = replace_once("line\nβπππ", "ππ", "").expect_err("overlapping pattern");
        assert!(err.to_string().contains("2:3 and 2:5"));
        assert!(count_matches("", "").is_err());
        Ok(())
    }

    #[test]
    fn bounded_capture_drains_overflow_and_replaces_invalid_bytes() -> Result<()> {
        assert_eq!(capture_pipe(&b"abc\xff"[..])?, "abc�");
        let mut input = std::io::Cursor::new(vec![0; 5 * 1024 * 1024]);
        assert!(capture_pipe(&mut input).is_err());
        assert_eq!(input.position(), input.get_ref().len() as u64);
        Ok(())
    }
}
