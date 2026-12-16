//! Workspace indexing, snapshots and diffs.
use super::Snapshot;
use anyhow::{Result, ensure};
use itertools::{EitherOrBoth, Itertools};
use similar::TextDiff;
use std::{
    fmt::Write,
    path::Path,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct Changes {
    pub summary: String,
    pub text: String,
}
pub fn changes(a: &Snapshot, b: &Snapshot) -> Changes {
    compare(a, b, &CancellationToken::new())
}
pub fn compare(a: &Snapshot, b: &Snapshot, stop: &CancellationToken) -> Changes {
    let (mut n, mut add, mut del) = (0, 0, 0);
    let mut text = String::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    const LIMIT: usize = 512 << 10;
    let mut omitted = 0;
    let mut truncated = false;
    for entry in a.iter().merge_join_by(b, |x, y| x.0.cmp(y.0)) {
        if stop.is_cancelled() {
            break;
        }
        let (path, x, y, kind) = match entry {
            EitherOrBoth::Left((p, x)) => (p, x.as_str(), "", "D"),
            EitherOrBoth::Right((p, y)) => (p, "", y.as_str(), "A"),
            EitherOrBoth::Both((p, x), (_, y)) => {
                if std::sync::Arc::ptr_eq(x, y) || x == y {
                    continue;
                }
                (p, x.as_str(), y.as_str(), "M")
            }
        };
        n += 1;
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            omitted += 1;
            continue;
        }
        if truncated && (x.is_empty() || y.is_empty()) {
            add += y.lines().count();
            del += x.lines().count();
            continue;
        }
        let diff = TextDiff::configure()
            .timeout(left.min(Duration::from_millis(200)))
            .diff_lines(x, y);
        let (mut plus, mut minus) = (0, 0);
        for op in diff.ops() {
            if op.tag() != similar::DiffTag::Equal {
                plus += op.new_range().len();
                minus += op.old_range().len();
            }
        }
        add += plus;
        del += minus;
        if !truncated {
            let _ = writeln!(
                text,
                "{kind} {path} +{plus} -{minus}\n{}",
                diff.unified_diff()
            );
            if text.len() > LIMIT {
                text.truncate(text.floor_char_boundary(LIMIT));
                text.push_str("\n[Diff truncated]\n");
                truncated = true;
            }
        }
    }
    let summary = if omitted > 0 {
        let _ = writeln!(text, "[Diff time limit: skipped {omitted} files]");
        format!("Edited {n} files · partial diff ({omitted} skipped)")
    } else if n > 0 {
        format!("Edited {n} files · +{add} -{del}")
    } else {
        String::new()
    };
    Changes { summary, text }
}
pub async fn git_diff(dir: &Path) -> Result<String> {
    use std::{process::Stdio, time::Duration};
    use tokio::io::AsyncReadExt;
    async fn read(stream: impl tokio::io::AsyncRead + Unpin, limit: u64) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        stream.take(limit + 1).read_to_end(&mut bytes).await?;
        ensure!(
            bytes.len() as u64 <= limit,
            "Git output too large; narrow the diff"
        );
        Ok(bytes)
    }
    let mut git = crate::shell::command("git");
    git.command_mut()
        .current_dir(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = tokio::task::spawn_blocking(move || git.spawn()).await??;
    let stdout = child.stdout().take().unwrap();
    let stderr = child.stderr().take().unwrap();
    let (out, err, status) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::try_join!(read(stdout, 1 << 20), read(stderr, 16 << 10), async {
            Ok(child.inner_mut().wait().await?)
        })
    })
    .await
    .map_err(|_| anyhow::anyhow!("Git diff timed out"))??;
    ensure!(status.success(), "{}", String::from_utf8_lossy(&err));
    Ok(String::from_utf8_lossy(&out).into_owned())
}
