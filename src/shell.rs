use anyhow::{Context, Result, ensure};
use process_wrap::tokio::*;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;
#[derive(serde::Deserialize)]
pub struct Args {
    pub command: String,
    pub description: String,
    pub timeout_s: Option<u64>,
}
/// The model always sees a single Bash tool. A runner controls where commands
/// execute and which transcript path is visible in that environment.
pub trait Runner {
    fn instructions(&self) -> &str {
        ""
    }
    fn transcript(&self, session: &Path) -> PathBuf {
        session.join("transcript.json")
    }
    fn execute(
        &mut self,
        args: &Args,
        cwd: &Path,
        session: &Path,
        output: &Path,
        cancel: &CancellationToken,
    ) -> impl Future<Output = Result<(String, i32)>> + Send;
}

pub struct Local;
impl Runner for Local {
    async fn execute(
        &mut self,
        args: &Args,
        cwd: &Path,
        session: &Path,
        output: &Path,
        cancel: &CancellationToken,
    ) -> Result<(String, i32)> {
        run(args, cwd, session, output, cancel).await
    }
}

fn is_wsl_stub(path: &Path) -> bool {
    let path = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace(char::from(92), "/");
    path.ends_with("/system32/bash.exe") || path.ends_with("/windowsapps/bash.exe")
}
fn bash() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("FREEHAND_BASH").filter(|v| !v.is_empty()) {
        return Ok(path.into());
    }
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
        "Set FREEHAND_BASH to the Git Bash executable"
    );
    Ok(path)
}
async fn run(
    args: &Args,
    cwd: &Path,
    dir: &Path,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(String, i32)> {
    run_with_env(args, cwd, dir, path, cancel, &[]).await
}

pub(crate) async fn run_with_env(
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
    let executable = tokio::task::spawn_blocking(bash).await??;
    let file = tokio::fs::File::create(path).await?.into_std().await;
    let err = file.try_clone()?;
    let mut cmd = CommandWrap::with_new(executable, |c| {
        c.arg(if cfg!(windows) { "-c" } else { "-lc" })
            .arg(&args.command)
            .current_dir(cwd)
            .env_remove("OPENAI_API_KEY")
            .env_remove(crate::acp::servers::BRIDGE)
            .env("ASSISTANT_SESSION", dir)
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(file)
            .stderr(err);
    });
    #[cfg(windows)]
    cmd.wrap(JobObject);
    #[cfg(unix)]
    cmd.wrap(ProcessGroup::leader());
    let stop = cancel.clone();
    let mut child = tokio::task::spawn_blocking(move || -> Result<_> {
        ensure!(!stop.is_cancelled(), "Interrupted");
        Ok(cmd.wrap(KillOnDrop).spawn()?)
    })
    .await??;
    let status = tokio::select! {
        // The wrapper waits for the entire group. A compiler cache or other
        // background helper may outlive a successful foreground command.
        r = child.inner_mut().wait() => Some(r?),
        _ = cancel.cancelled() => None,
        _ = tokio::time::sleep(Duration::from_secs(secs)) => None
    };
    let (code, label) = if let Some(s) = status {
        // Keep the leader's status, but don't leave its helpers behind.
        #[cfg(windows)]
        drop(child); // closing the job with KillOnDrop terminates remaining members
        #[cfg(unix)]
        let _ = child.start_kill();
        (s.code().unwrap_or(-1), "exit")
    } else {
        child.start_kill()?;
        tokio::time::timeout(Duration::from_secs(5), child.wait()).await??;
        (
            124,
            if cancel.is_cancelled() {
                "interrupted"
            } else {
                "timeout"
            },
        )
    };
    let out = preview(path, 40_000).await?;
    Ok((format!("{out}\n[{label} {code}]"), code))
}

// Keep both ends without reading an arbitrarily large file into memory.
async fn preview(path: &Path, limit: usize) -> Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let bytes = file.metadata().await?.len();
    let bound = limit * 4;
    let mut buf = vec![];
    (&mut file).take(bound as u64).read_to_end(&mut buf).await?;
    let head = String::from_utf8_lossy(&buf);
    let (tail, omitted) = if bytes > bound as u64 {
        file.seek(std::io::SeekFrom::End(-((bound / 2) as i64)))
            .await?;
        let mut end = vec![];
        file.take((bound / 2) as u64).read_to_end(&mut end).await?;
        (
            String::from_utf8_lossy(&end).into_owned(),
            "middle".to_string(),
        )
    } else {
        let count = head.chars().count();
        if count <= limit {
            return Ok(head.into_owned());
        }
        (head.to_string(), format!("{} chars", count - limit))
    };
    let first: String = head.chars().take(limit / 2).collect();
    let last: String = tail
        .chars()
        .rev()
        .take(limit - limit / 2)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    Ok(format!(
        "{first}
[{omitted} truncated; full output: {}]
{last}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn timeout_stops_child_and_preserves_output() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let args = Args {
            command: "echo before; sleep 10; echo after".into(),
            description: String::new(),
            timeout_s: Some(1),
        };
        let (text, code) = run(&args, p, p, &p.join("out"), &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(code, 124);
        assert!(text.contains("before"));
        assert!(!text.contains("after"));
    }
}

#[test]
fn rejects_windows_bash_stubs() {
    for p in [
        "C:/Windows/System32/bash.exe",
        "C:/Users/name/WindowsApps/bash.exe",
    ] {
        assert!(is_wsl_stub(Path::new(p)))
    }
    assert!(!is_wsl_stub(Path::new("C:/Git/bin/bash.exe")));
}
#[tokio::test]
async fn preview_preserves_both_ends() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("text");
    for n in [10, 100, 100000] {
        let raw = "a".repeat(n) + &"b".repeat(n);
        tokio::fs::write(&p, &raw).await.unwrap();
        let text = preview(&p, 50).await.unwrap();
        if n == 10 {
            assert_eq!(text, raw)
        } else {
            assert!(text.starts_with(&"a".repeat(25)));
            assert!(text.ends_with(&"b".repeat(25)));
            if n == 100 {
                assert!(text.contains("150 chars truncated"))
            }
        }
    }
}
#[tokio::test]
async fn invalid_timeouts_never_start_a_command() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for secs in [0, 86401] {
        let args = Args {
            command: "echo invalid".into(),
            description: String::new(),
            timeout_s: Some(secs),
        };
        assert!(
            run(&args, p, p, &p.join("out"), &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(!p.join("out").exists())
    }
}
