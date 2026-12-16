//! Workspace indexing, snapshots and diffs.
use super::read;
use anyhow::{Result, ensure};
use similar::TextDiff;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use tokio_util::sync::CancellationToken;

pub type Snapshot = BTreeMap<String, String>;
pub fn snapshot(dir: &Path) -> Snapshot {
    scan(dir, &CancellationToken::new())
}

fn candidates(dir: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    ignore::WalkBuilder::new(dir)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "target" | "node_modules" | ".venv" | "__pycache__" | ".cache")
            )
        })
        .build()
        .flatten()
}

/// The mention menu only needs names, not a second copy of the workspace.
pub fn files(dir: &Path, stop: &CancellationToken) -> Vec<String> {
    let mut names: Vec<_> = candidates(dir)
        .take_while(|_| !stop.is_cancelled())
        .filter(|e| e.file_type().is_some_and(|f| f.is_file()))
        .filter_map(|e| {
            e.path()
                .strip_prefix(dir)
                .ok()
                .map(|p| p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
        })
        .take(30000)
        .collect();
    names.sort();
    names
}

pub fn scan(dir: &Path, stop: &CancellationToken) -> Snapshot {
    let mut out = Snapshot::new();
    let mut bytes = 0;
    for e in candidates(dir) {
        if stop.is_cancelled() {
            break;
        }
        if !e.file_type().is_some_and(|f| f.is_file())
            || !e.metadata().is_ok_and(|m| m.len() <= 512 * 1024)
        {
            continue;
        }
        if let Ok(rel) = e.path().strip_prefix(dir)
            && let Some(s) = read(e.path(), 512 * 1024)
            && !s.contains('\0')
        {
            bytes += s.len();
            out.insert(
                rel.to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/"),
                s,
            );
            if bytes > 64 << 20 || out.len() >= 30000 {
                break;
            }
        }
    }
    out
}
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
    for path in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        if stop.is_cancelled() {
            break;
        }
        let (x, y) = (a.get(path), b.get(path));
        if x == y {
            continue;
        }
        n += 1;
        let kind = if x.is_none() {
            "A"
        } else if y.is_none() {
            "D"
        } else {
            "M"
        };
        let diff = TextDiff::configure()
            .timeout(std::time::Duration::from_millis(200))
            .diff_lines(x.map_or("", String::as_str), y.map_or("", String::as_str));
        let mut plus = 0;
        let mut minus = 0;
        for op in diff.ops() {
            if op.tag() != similar::DiffTag::Equal {
                plus += op.new_range().len();
                minus += op.old_range().len();
            }
        }
        add += plus;
        del += minus;
        if text.len() < 512 * 1024 {
            text.push_str(&format!(
                "{kind} {path} +{plus} -{minus}\n{}\n",
                diff.unified_diff()
            ))
        }
    }
    Changes {
        summary: if n > 0 {
            format!("Edited {n} files · +{add} -{del}")
        } else {
            String::new()
        },
        text,
    }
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
    let mut child = tokio::process::Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
        ])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (out, err, status) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::try_join!(read(stdout, 1 << 20), read(stderr, 16 << 10), async {
            Ok(child.wait().await?)
        })
    })
    .await
    .map_err(|_| anyhow::anyhow!("Git diff timed out"))??;
    ensure!(status.success(), "{}", String::from_utf8_lossy(&err));
    Ok(String::from_utf8_lossy(&out).into_owned())
}
