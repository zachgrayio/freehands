//! Python Freehand's private per-worktree Git store and per-session turn index.
//! Patches are display data only; restore always uses Git objects.
mod command;
pub(crate) use command::CommandEdits;
mod embedded;
mod evidence;
mod ignored;
pub(crate) use ignored::IgnoredTargets;
pub use ignored::{IgnoredFile, IgnoredPreviews};
mod migration;
mod peers;
mod transition;
pub(crate) use evidence::{Observation, command_paths};
pub use peers::PeerTurns;
pub use transition::GitUpdate;

mod git;
mod restore;
#[cfg(test)]
mod tests;
use super::Session;
use crate::storage;
use anyhow::{Context, Result, ensure};
use embedded::Boundary;
pub(crate) use git::{ignores_case, project_git, resolved};
pub use restore::{Plan, Recovery, Rejection, Restore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering::Relaxed},
    },
    time::{SystemTime, UNIX_EPOCH},
};

/// Handle to a workspace's private Git snapshot store and session checkpoint index.
#[derive(Clone)]
pub struct Snapshots {
    git: PathBuf,
    root: PathBuf,
    session: PathBuf,
    ignore_case: bool,
    timeouts: Arc<AtomicU8>,
    preview_ignored: bool,
    #[cfg(test)]
    timeout: std::time::Duration,
}
#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    commit: String,
    label: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    ignored: std::collections::BTreeSet<String>,
    time: f64,
    #[serde(default)]
    owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evidence: Option<evidence::Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end_time: Option<f64>,
}
impl Entry {
    fn baseline(&self) -> &String {
        self.evidence
            .as_ref()
            .and_then(|ev| ev.git_base.as_ref())
            .unwrap_or(&self.commit)
    }
}
// Persisted IDs are full hashes. Oid::from_str always assumes SHA-1,
// even when the repository was opened with SHA-256 support.
fn oid(id: &str) -> Result<git2::Oid, git2::Error> {
    let format = match id.len() {
        40 => git2::ObjectFormat::Sha1,
        64 => git2::ObjectFormat::Sha256,
        _ => return Err(git2::Error::from_str("Expected full Git object ID")),
    };
    git2::Oid::from_str_ext(id, format)
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "yes" | "true" | "on"
        )
    })
}
fn windows_mount(dir: &Path) -> bool {
    cfg!(target_os = "linux")
        && dir
            .strip_prefix("/mnt")
            .ok()
            .and_then(|p| p.iter().next())
            .is_some_and(|drive| {
                drive.len() == 1 && drive.as_encoded_bytes()[0].is_ascii_alphabetic()
            })
        && fs::read_to_string("/proc/version")
            .is_ok_and(|s| s.to_ascii_lowercase().contains("microsoft"))
}
fn valid_id(id: &str) -> Result<()> {
    ensure!(
        matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid checkpoint ID"
    );
    Ok(())
}
fn verified_until(dir: &Path) -> f64 {
    fs::read(dir.join("verified-until.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<f64>(&b).ok())
        .unwrap_or_default()
}
fn entries(session: &Path) -> Result<Vec<Entry>> {
    let file = session.join("snapshots.json");
    if !file.try_exists()? {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}

/// Active turn checkpoint handle for recording per-command and end-of-turn diffs.
pub struct Turn {
    ignored: std::sync::Mutex<ignored::History>,
    git: std::sync::Mutex<transition::Tracker>,
    repo: Snapshots,
    /// Commit hash recorded before the turn began.
    pub start: String,
}
/// Map from diff header key (e.g. `M src/lib.rs`) to its selective undo handle.
pub type Checkpoints = HashMap<String, Restore>;
/// Unified diff text paired with selective per-file restore checkpoints.
#[non_exhaustive]
#[derive(Debug, Default)]
pub struct Diff {
    /// Local-only, non-serializable data. Never part of the patch text or undo rights.
    pub ignored_previews: IgnoredPreviews,
    /// Read-only project updates, separate from authored changes.
    pub git_updates: Vec<GitUpdate>,
    /// Formatted unified diff text for display.
    pub text: Arc<String>,
    /// Undoable per-file actions keyed by diff header line.
    pub actions: Checkpoints,
    pub(crate) edits: Option<CommandEdits>,
    pub(crate) external: Vec<String>,
    paths: Vec<String>,
    offsets: Vec<usize>,
    // Exact peer command boundaries already shown as notices in this turn.
    peer_notices: Vec<(String, String)>,
}
impl Diff {
    /// Create a diff payload from rendered patch text and undo actions.
    pub fn new(text: Arc<String>, actions: Checkpoints) -> Self {
        Self {
            text,
            actions,
            ..Self::default()
        }
    }
}
impl Snapshots {
    /// Open or locate the private snapshot store for `s`'s workspace.
    pub fn new(s: &Session) -> Result<Self> {
        let root = resolved(&s.meta.cwd)?;
        let session = resolved(&s.dir)?;
        Self::for_workspace(root, session, s.snapshot_timeouts.clone())
    }

    /// Record a fresh tree, not an authorship claim. Never close a dead
    /// session's turn or add an Undo action to a surviving session.
    pub(crate) async fn reverify(home: &Path, root: &Path, sid: uuid::Uuid) -> Result<()> {
        let session = home.join("sessions").join(sid.to_string());
        let root = resolved(root)?;
        match Self::for_workspace(root.clone(), session, Arc::default()) {
            Ok(repo) => {
                let _lock = repo.lock().await?;
                repo.commit("verify interrupted workspace edit").await?;
                // Bound uncertainty only for checkpoints taken after verified
                // recovery. Do not synthesize a completed turn or authorship.
                if repo.session.is_dir() {
                    storage::atomic(&repo.session.join("verified-until.json"), &now())?;
                }
            }
            Err(_) => {
                // Respect disabled snapshots: inspect without creating a private repository.
                match git2::Repository::open(&root) {
                    Ok(db) => {
                        let mut opts = git2::StatusOptions::new();
                        opts.include_untracked(true).recurse_untracked_dirs(true);
                        db.statuses(Some(&mut opts))?;
                    }
                    Err(e) if e.code() == git2::ErrorCode::NotFound => {
                        for entry in ignore::WalkBuilder::new(&root).hidden(false).build() {
                            entry?.metadata()?;
                        }
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(())
    }

    fn for_workspace(root: PathBuf, session: PathBuf, timeouts: Arc<AtomicU8>) -> Result<Self> {
        let home = session
            .parent()
            .and_then(Path::parent)
            .context("Missing Freehands home")?;
        ensure!(
            !on("FREEHANDS_NO_SNAPSHOTS"),
            "Undo is off (FREEHANDS_NO_SNAPSHOTS)"
        );
        ensure!(
            root.parent().is_some()
                && std::env::home_dir()
                    .and_then(|p| resolved(&p).ok())
                    .as_ref()
                    != Some(&root),
            "Undo is off in the home or root directory"
        );
        ensure!(
            !windows_mount(&root) || on("FREEHANDS_FORCE_SNAPSHOTS"),
            "Undo is off on WSL Windows drives (set FREEHANDS_FORCE_SNAPSHOTS=1 to override)"
        );
        ensure!(
            !home.starts_with(&root),
            "Undo is off inside a workspace containing FREEHANDS_HOME"
        );
        let own = session.join("snapshots.git");
        let git = if own.join("HEAD").exists() {
            own
        } else {
            let key = format!(
                "{:x}",
                Sha256::digest(root.to_str().context("Invalid workspace path")?.as_bytes())
            );
            let name = root
                .file_name()
                .context("Missing workspace directory name")?
                .to_string_lossy();
            home.join("snapshots")
                .join(format!("{name}-{}", &key[..16]))
        };
        Ok(Self {
            ignore_case: git::ignores_case(&root),
            timeouts,
            preview_ignored: false,
            #[cfg(test)]
            timeout: git::TIMEOUT,
            git,
            root,
            session,
        })
    }
    // Call only with the workspace lock held and a fresh tree. Never date a
    // crash by mtime: it can precede the last write by an arbitrary interval.
    fn verify_inactive(&self) -> Result<()> {
        for (root, archive) in [
            (
                self.session
                    .parent()
                    .context("Missing sessions directory")?
                    .to_owned(),
                false,
            ),
            (self.git.join("departures"), true),
        ] {
            if archive && !root.try_exists()? {
                continue;
            }
            for item in fs::read_dir(root)? {
                let dir = item?.path();
                let file = dir.join("snapshots.json");
                if dir == self.session
                    || !file.is_file()
                    || (!archive && !restore::same_folder(&dir, &self.root))
                {
                    continue;
                }
                let marker = dir.join("verified-until.json");
                if let Ok(recorded) = marker.metadata().and_then(|m| m.modified())
                    && file.metadata()?.modified()? <= recorded
                {
                    continue;
                }
                if entries(&dir).is_ok_and(|v| v.iter().all(|e| e.end_time.is_some())) {
                    continue;
                }
                // Departure archives are immutable between migrations under this lock.
                if archive {
                    storage::atomic(&marker, &now())?;
                } else if let Ok(_inactive) = crate::session::discovery::lock_session(&dir) {
                    storage::atomic(&marker, &now())?;
                }
            }
        }
        Ok(())
    }
    fn save(&self, entries: &[Entry]) -> Result<()> {
        storage::atomic(&self.session.join("snapshots.json"), &entries)
    }
    /// Record a pre-turn workspace checkpoint and return a handle for the active turn.
    pub async fn checkpoint(self, label: &str) -> Result<Turn> {
        self.checkpoint_for(label, false).await
    }
    /// Start a turn with durable per-command attribution for participating agents.
    pub async fn checkpoint_for(self, label: &str, coordinated: bool) -> Result<Turn> {
        ensure!(
            self.timeouts.load(Relaxed) < 2,
            "Undo is off for this session after two checkpoint timeouts"
        );
        let _lock = self.lock().await?;
        let label: String = label.chars().take(200).collect();
        let result = async {
            self.refresh_ignores().await?;
            self.commit(&format!("before: {label}")).await
        }
        .await;
        if result
            .as_ref()
            .is_err_and(|e| e.is::<tokio::time::error::Elapsed>())
        {
            self.timeouts.fetch_add(1, Relaxed);
        } else {
            self.timeouts.store(0, Relaxed);
        }
        let start = result?;
        self.verify_inactive()?;
        let mut list = entries(&self.session)?;
        list.push(Entry {
            commit: start.clone(),
            label,
            ignored: Default::default(),
            time: now(),
            owner: self
                .session
                .file_name()
                .context("Missing session directory name")?
                .to_string_lossy()
                .into_owned(),
            evidence: coordinated.then(evidence::Evidence::new),
            end: None,
            end_time: None,
        });
        self.save(&list)?;
        Ok(Turn {
            ignored: Default::default(),
            git: std::sync::Mutex::new(transition::Tracker::new(&self, &start)),
            repo: self,
            start,
        })
    }
    /// Render the diff from either the first or latest turn checkpoint to the current worktree.
    pub async fn changes(&self, all: bool, path: &str) -> Result<String> {
        let _lock = self.lock().await?;
        let list = entries(&self.session)?;
        let entry = if all { list.first() } else { list.last() }
            .context("Nothing to compare yet. Send a message first.")?;
        let end = self.commit("now").await?;
        let base = entry.baseline();
        let mut diff = self.diff(base, &end, None, path).await?;
        if let Some(mut ev) = entry.evidence.clone() {
            if all {
                for e in list.iter().skip(1) {
                    ev.extend(e);
                }
            }
            ev.finish(self, base, &end, entry.time, &mut diff, false)
                .await?;
        }
        Ok(Arc::unwrap_or_clone(diff.text))
    }
    async fn diff(
        &self,
        before: &str,
        after: &str,
        turn: Option<&str>,
        path: &str,
    ) -> Result<Diff> {
        valid_id(before)?;
        valid_id(after)?;
        // One traversal. With -z Git emits raw records, numstat rows, a NUL,
        // then the unified patches, all in the same path order.
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--raw",
            "--numstat",
            "-z",
            "-p",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--unified=3",
            before,
            after,
            "--",
        ];
        if !path.is_empty() {
            args.push(path);
        }
        let data = self.bytes(&args).await?;
        if data.is_empty() {
            return Ok(Diff::default());
        }
        let raw = String::from_utf8_lossy(&data);
        let (index, patch) = raw
            .split_once("\0\0")
            .context("Missing Git diff metadata")?;
        let mut records = index.split('\0').peekable();
        let mut files = Vec::new();
        while records.peek().is_some_and(|s| s.starts_with(':')) {
            let status = records
                .next()
                .context("Missing file status record")?
                .chars()
                .last()
                .context("Missing file status")?;
            let path = records.next().context("Missing diff path")?;
            files.push((status, path));
        }
        let mut paths = Vec::with_capacity(files.len());
        let db = std::cell::OnceCell::new();
        let mut bodies = patch.split("\ndiff --git ");
        let mut text = String::with_capacity(patch.len());
        let mut actions = Checkpoints::new();
        let mut offsets = Vec::with_capacity(files.len());
        for (status, path) in files {
            use std::fmt::Write;
            let mut counts = records
                .next()
                .context("Missing Git numstat")?
                .splitn(3, '\t');
            let mut count = || {
                counts
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0)
            };
            let (plus, minus) = (count(), count());
            ensure!(counts.next() == Some(path), "Inconsistent Git diff paths");
            let body = bodies.next().context("Missing file patch")?;
            // Comparing across the ignore transition (e.g. /diff all) must
            // not present an index-only removal as a real file deletion.
            if status == 'D'
                && self.root.join(path).exists()
                && let Some(repo) = db.get_or_init(|| self.workspace_db().ok())
                && repo.status_should_ignore(Path::new(path)).unwrap_or(false)
            {
                continue;
            }
            paths.push(path.to_owned());
            offsets.push(text.len());
            let key = if path.chars().any(char::is_control) {
                format!("{status} {}", path.escape_default())
            } else {
                format!("{status} {path}")
            };
            writeln!(text, "{key} +{plus} -{minus}")?;
            if let Some((_, hunk)) = body.split_once("\n@@ ") {
                writeln!(text, "@@ {}", hunk.trim_end_matches('\n'))?;
            } else if let Some((_, metadata)) = body.split_once('\n') {
                writeln!(text, "{}", metadata.trim_end_matches('\n'))?;
            }
            if let Some(turn) = turn
                && restore::valid(path)
            {
                actions.insert(
                    key,
                    Restore {
                        local_only: false,
                        turn: turn.into(),
                        before: before.into(),
                        after: after.into(),
                        status,
                        path: path.into(),
                    },
                );
            }
        }
        Ok(Diff {
            offsets,
            paths,
            text: Arc::new(text),
            actions,
            ..Diff::default()
        })
    }
}
impl Turn {
    /// Capture a pre-command snapshot boundary for inline diff tracking.
    pub async fn boundary(&self) -> Result<String> {
        let (_lock, before) = self.repo.command_tree(Boundary::Before).await?;
        self.advance_git(&before, true)?;
        Ok(before)
    }
    fn advance_git(&self, end: &str, external: bool) -> Result<transition::Movement> {
        self.git
            .lock()
            .map_err(|_| anyhow::anyhow!("Git tracker unavailable"))?
            .advance(&self.repo, end, external)
    }
    /// Diff the workspace since `from`, either as an uncommitted preview or a committed boundary.
    pub async fn command(&self, from: &str, preview: bool) -> Result<Diff> {
        valid_id(from)?;
        let phase = if preview {
            Boundary::Preview(from.to_owned())
        } else {
            Boundary::After(from.to_owned())
        };
        let (_lock, end) = self.repo.command_tree(phase).await?;
        if end == from {
            return Ok(Diff::default());
        }
        self.repo
            .diff(from, &end, (!preview).then_some(self.start.as_str()), "")
            .await
    }
    /// Finalize the turn checkpoint, record its end commit, and return the full turn diff.
    pub async fn finish(&self) -> Result<Diff> {
        let _lock = self.repo.lock().await?;
        let end = self.repo.commit("now").await?;
        let mut list = entries(&self.repo.session)?;
        let e = list
            .iter_mut()
            .find(|e| e.commit == self.start)
            .context("Missing turn checkpoint")?;
        self.advance_git(&end, true)?;
        let (base, updates) = {
            let git = self
                .git
                .lock()
                .map_err(|_| anyhow::anyhow!("Git tracker unavailable"))?;
            (git.base.clone(), git.updates.clone())
        };
        if base != self.start {
            e.evidence
                .get_or_insert_with(evidence::Evidence::new)
                .git_base = Some(base.clone());
        }
        e.end = Some(end.clone());
        e.end_time = Some(now());
        let mut diff = self.repo.diff(&base, &end, Some(&self.start), "").await?;
        if let Some(evidence) = &mut e.evidence {
            evidence
                .finish(&self.repo, &base, &end, e.time, &mut diff, false)
                .await?;
        }
        diff.git_updates = updates;
        self.finish_ignored(&mut diff, &e.ignored);
        self.repo.save(&list)?;
        Ok(diff)
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
impl Snapshots {
    pub(crate) async fn measure_lock(&self) -> Result<std::time::Duration> {
        let start = std::time::Instant::now();
        let _lock = self.lock().await?;
        Ok(start.elapsed())
    }
}
