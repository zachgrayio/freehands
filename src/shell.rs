use anyhow::{Context, Result, ensure};
use process_wrap::tokio::*;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
#[derive(serde::Deserialize)]
pub struct Args {
    pub command: String,
    pub description: String,
    pub timeout_s: Option<u64>,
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
    which::which("bash").context("Install bash or Git Bash")
}
pub async fn run(
    args: &Args,
    cwd: &Path,
    dir: &Path,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(String, i32)> {
    let secs = args.timeout_s.unwrap_or(120);
    ensure!((1..=86400).contains(&secs), "Invalid timeout");
    let file = tokio::fs::File::create(path).await?.into_std().await;
    let err = file.try_clone()?;
    let mut cmd = CommandWrap::with_new(bash()?, |c| {
        c.arg(if cfg!(windows) { "-c" } else { "-lc" })
            .arg(&args.command)
            .current_dir(cwd)
            .env_remove("OPENAI_API_KEY")
            .env("ASSISTANT_SESSION", dir)
            .stdin(Stdio::null())
            .stdout(file)
            .stderr(err);
    });
    #[cfg(windows)]
    cmd.wrap(JobObject);
    #[cfg(unix)]
    cmd.wrap(ProcessGroup::leader());
    let mut child = cmd.wrap(KillOnDrop).spawn()?;
    let status = tokio::select! {
        r = child.wait() => Some(r?),
        _ = cancel.cancelled() => None,
        _ = tokio::time::sleep(Duration::from_secs(secs)) => None
    };
    let (code, label) = if let Some(s) = status {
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
    let mut buf = vec![];
    tokio::fs::File::open(path)
        .await?
        .take(160001)
        .read_to_end(&mut buf)
        .await?;
    let text = String::from_utf8_lossy(&buf);
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(40000).collect();
    if chars.next().is_some() {
        out.push_str(&format!("\n[truncated; full output: {}]", path.display()))
    }
    Ok((format!("{out}\n[{label} {code}]"), code))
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
