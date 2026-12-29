//! Session discovery and management. Only validated IDs become path components.
use super::{Meta, Session, journal};
use crate::storage::LockGuard;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

// Keep lock contention distinct from I/O failures for clients that can retry.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AccessError {
    Missing,
    WrongFolder,
    Locked,
}

impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "No matching session",
            Self::WrongFolder => "No matching session in this folder",
            Self::Locked => "Session already in use",
        })
    }
}

fn check_dir(dir: &Path) -> Result<()> {
    match dir.symlink_metadata() {
        Ok(m) => ensure!(m.is_dir(), "Not a session directory"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(e).context(AccessError::Missing);
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub(super) fn lock_session(dir: &Path) -> Result<fs::File> {
    check_dir(dir)?;
    crate::storage::try_lock(&dir.join("session.lock"))?.context(AccessError::Locked)
}

pub(super) fn metadata(dir: &Path, cwd: Option<&Path>) -> Option<Meta> {
    let file = dir.join("session.json");
    if !dir.symlink_metadata().ok()?.is_dir() || !file.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let data = fs::read(file).ok()?;
    let row: Meta = serde_json::from_slice(&data).ok()?;
    (cwd.is_none_or(|cwd| row.cwd == cwd)
        && dir.file_name()? == row.id.as_str()
        && Uuid::parse_str(&row.id).is_ok_and(|id| id.to_string() == row.id))
    .then_some(row)
}
fn matching<'a>(
    home: &Path,
    cwd: Option<&'a Path>,
    prefix: &'a str,
) -> Result<impl Iterator<Item = Meta> + 'a> {
    let entries = match fs::read_dir(home.join("sessions")) {
        Ok(d) => Some(d),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    Ok(entries
        .into_iter()
        .flatten()
        .flatten()
        .filter(move |e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(prefix))
        })
        .filter_map(move |e| metadata(&e.path(), cwd)))
}
// A shell started in a nested folder can keep the entire checkout in use.
// This check supplements the exact-root roster fence during removal.
pub(crate) fn active_under(home: &Path, root: &Path) -> Result<Vec<String>> {
    let mut ids = vec![];
    for m in matching(home, None, "")? {
        if m.active_under(home, root, || {
            super::undo::resolved(&m.cwd).is_ok_and(|p| p.starts_with(root))
        }) {
            ids.push(m.id);
        }
    }
    Ok(ids)
}

/// List sessions belonging to `cwd`, ordered newest first.
pub fn list(home: &Path, cwd: &Path) -> Result<Vec<Meta>> {
    inventory(home, Some(cwd))
}

/// All saved sessions across workspaces, including untitled sessions.
pub fn all(home: &Path) -> Result<Vec<Meta>> {
    Ok(inventory(home, None)?
        .into_iter()
        .map(|m| m.with_title(home))
        .collect())
}

// ACP includes empty sessions. Use IDs to break ties for stable pagination.
pub(crate) fn inventory(home: &Path, cwd: Option<&Path>) -> Result<Vec<Meta>> {
    let mut rows: Vec<_> = matching(home, cwd, "")?.collect();
    rows.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    Ok(rows)
}
pub(super) fn find(home: &Path, cwd: &Path, prefix: &str) -> Result<Meta> {
    lookup(home, Some(cwd), prefix)
}

/// CLI and browser IDs are global. ACP and --continue stay folder-scoped.
pub fn resolve(home: &Path, prefix: &str) -> Result<Meta> {
    ensure!(!prefix.is_empty(), "Expected a session ID");
    lookup(home, None, prefix).map(|m| m.with_title(home))
}

fn lookup(home: &Path, cwd: Option<&Path>, prefix: &str) -> Result<Meta> {
    let missing = if cwd.is_some() {
        "No matching session in this folder"
    } else {
        "No matching session"
    };
    // Only canonical IDs may become path components. Never join arbitrary input.
    if Uuid::parse_str(prefix).is_ok_and(|id| id.to_string() == prefix) {
        let dir = home.join("sessions").join(prefix);
        check_dir(&dir)?;
        let row = metadata(&dir, None).context("Invalid session metadata")?;
        if cwd.is_some_and(|cwd| row.cwd != cwd) {
            return Err(anyhow::Error::msg(AccessError::WrongFolder));
        }
        return Ok(row);
    }
    let mut rows = matching(home, cwd, prefix)?;
    if prefix.is_empty() {
        return rows
            .min_by_key(|m| std::cmp::Reverse(m.updated))
            .context(missing);
    }
    let row = rows.next().context(missing)?;
    ensure!(rows.next().is_none(), "Ambiguous session prefix");
    Ok(row)
}

/// Fall back to the first user message, or the linked branch for an empty worktree.
/// Stop at that row rather than reading a long transcript or loading tool output.
pub fn browse(home: &Path, cwd: Option<&Path>) -> Result<Vec<Meta>> {
    let mut rows: Vec<_> = matching(home, cwd, "")?
        .map(|m| m.with_title(home))
        .filter(|m| m.calls > 0 || !m.title.is_empty())
        .collect();
    rows.sort_by_key(|m| std::cmp::Reverse(m.updated));
    Ok(rows)
}

impl Meta {
    pub(crate) fn active_under(
        &self,
        home: &Path,
        root: &Path,
        alias: impl FnOnce() -> bool,
    ) -> bool {
        (self.cwd.starts_with(root) || alias())
            && crate::lock(&home.join("sessions").join(&self.id).join("session.lock")).is_err()
    }

    fn with_title(mut self, home: &Path) -> Self {
        if self.title.is_empty() {
            self.title = first_line(&home.join("sessions").join(&self.id));
            // Derive this only for display. Existing worktree sessions benefit
            // too, and the first real message will replace the fallback.
            if self.title.is_empty()
                && self.calls == 0
                && self.cwd.join(".git").is_file()
                && let Ok(layout) = crate::workspace::worktree::Layout::discover(&self.cwd)
                && let Some(branch) = layout.badge()
            {
                self.title = branch;
            }
        }
        self
    }
}

fn first_line(dir: &Path) -> String {
    let mut title = String::new();
    let stop = tokio_util::sync::CancellationToken::new();
    let _ = journal::replay_text(dir, &stop, |role, text| {
        if matches!(role, journal::Role::User) {
            let line = text.trim().lines().next().unwrap_or_default();
            title = line.chars().take(80).collect();
            if title.len() < line.len() {
                title.pop();
                title.push('…');
            }
            if title.is_empty() {
                title = "(untitled)".into();
            }
            stop.cancel();
        }
    });
    title
}

// Windows refuses to move a directory with an open session.lock. Guard only
// the handoff: openers take a shared gate while acquiring session.lock; a
// mover takes it exclusively until the now-closed directory is in trash.
#[cfg(windows)]
pub(super) fn move_gate(home: &Path, moving: bool) -> Result<fs::File> {
    move_gate_checked(home, moving, None)
}
#[cfg(windows)]
fn move_gate_checked(home: &Path, moving: bool, cancel: Cancellation<'_>) -> Result<fs::File> {
    let gate = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("sessions.lock"))?;
    if moving {
        gate.lock()?;
    } else if let Some(cancel) = cancel {
        loop {
            ensure!(!cancel.is_cancelled(), "Metadata request cancelled");
            match gate.try_lock_shared() {
                Ok(()) => break,
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
                Err(std::fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
            }
        }
    } else {
        gate.lock_shared()?;
    }
    Ok(gate)
}

fn locked(home: &Path, id: &str) -> Result<(PathBuf, LockGuard, PathBuf)> {
    ensure!(
        Uuid::parse_str(id)?.to_string() == id,
        "Expected a full session ID"
    );
    let dir = home.join("sessions").join(id);
    let guard = LockGuard(lock_session(&dir)?);
    let meta = metadata(&dir, None).context("Session changed")?;
    Ok((dir, guard, meta.cwd))
}

type Cancellation<'a> = Option<&'a tokio_util::sync::CancellationToken>;

fn write_title(dir: &Path, title: &str, cancel: Cancellation<'_>) -> Result<()> {
    ensure!(!title.trim().is_empty(), "Expected a title");
    let path = dir.join("session.json");
    let mut data: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    data["title"] = title.trim().into();
    crate::storage::atomic_checked(&path, &data, cancel)
}

/// Rename a closed session by full UUID after acquiring its session lock.
pub fn rename(home: &Path, id: &str, title: &str) -> Result<()> {
    rename_checked(home, id, title, None)
}

pub(crate) fn rename_checked(
    home: &Path,
    id: &str,
    title: &str,
    cancel: Cancellation<'_>,
) -> Result<()> {
    #[cfg(windows)]
    let _gate = move_gate_checked(home, false, cancel)?;
    let (dir, _lock, _) = locked(home, id)?;
    write_title(&dir, title, cancel)
}

fn persist_title(
    dir: &Path,
    title: &str,
    cancel: Cancellation<'_>,
    initial: impl FnOnce() -> Meta,
) -> Result<()> {
    ensure!(!title.is_empty(), "Usage: /rename <title>");
    let path = dir.join("session.json");
    if path.try_exists()? {
        write_title(dir, title, cancel)
    } else {
        let mut meta = initial();
        meta.title = title.into();
        crate::storage::atomic_checked(&path, &meta, cancel)
    }
}

impl Session {
    /// The current session already owns its lock. Do not rewrite the editable
    /// transcript or update the conversation time just to change a title.
    pub fn rename(&mut self, title: &str) -> Result<()> {
        self.rename_checked(title, None)
    }
    pub(crate) fn rename_checked(&mut self, title: &str, cancel: Cancellation<'_>) -> Result<()> {
        let title = title.trim();
        persist_title(&self.dir, title, cancel, || self.meta.clone())?;
        self.meta.title = title.into();
        Ok(())
    }

    /// Rename without blocking the UI executor. Keep the lock alive even if
    /// the caller is cancelled while the atomic write is still running.
    pub async fn rename_async(&mut self, title: String) -> Result<()> {
        let (dir, meta, lock) = (self.dir.clone(), self.meta.clone(), self.lock.clone());
        self.meta.title = tokio::task::spawn_blocking(move || -> Result<String> {
            let _lock = lock;
            persist_title(&dir, title.trim(), None, || meta)?;
            Ok(if title.len() == title.trim().len() {
                title
            } else {
                title.trim().into()
            })
        })
        .await??;
        Ok(())
    }
}

fn relocate(home: &Path, id: &str) -> Result<(PathBuf, PathBuf)> {
    #[cfg(windows)]
    let _gate = move_gate(home, true)?;
    let (dir, _lock, cwd) = locked(home, id)?;
    #[cfg(windows)]
    drop(_lock);
    Ok((move_to_trash(home, id, dir)?, cwd))
}

fn move_to_trash(home: &Path, id: &str, dir: PathBuf) -> Result<PathBuf> {
    let trash = home.join("trash");
    fs::create_dir_all(&trash)?;
    let mut dest = trash.join(id);
    if dest.try_exists()? {
        dest = trash.join(format!("{id}-{}", Uuid::new_v4()));
    }
    fs::rename(dir, &dest)?;
    Ok(dest)
}

// Claim every session before moving even one. Keep all locks across the
// folder operation. The global Windows move gate is only needed for the
// handoff, not while Git runs or a directory tree is being removed.
pub(crate) struct TrashBatch {
    rows: Vec<(String, PathBuf, LockGuard)>,
}

impl TrashBatch {
    pub(crate) fn claim(
        home: &Path,
        expected: &std::collections::BTreeMap<String, PathBuf>,
    ) -> Result<Self> {
        #[cfg(windows)]
        let _gate = move_gate(home, false)?;
        let mut rows = Vec::new();
        for (id, folder) in expected {
            let (dir, guard, cwd) = locked(home, id).context("Session changed or still in use")?;
            ensure!(cwd == *folder, "Session moved; please confirm again");
            rows.push((id.clone(), dir, guard));
        }
        if !rows.is_empty() {
            fs::create_dir_all(home.join("trash"))?;
        }
        Ok(Self { rows })
    }

    pub(crate) fn commit(self, home: &Path) -> Result<()> {
        #[cfg(windows)]
        let _gate = move_gate(home, true)?;
        for (id, dir, _guard) in self.rows {
            #[cfg(windows)]
            drop(_guard);
            move_to_trash(home, &id, dir)
                .with_context(|| format!("Could not move session {id} to trash"))?;
        }
        Ok(())
    }
}

/// Trash a session and return its last saved folder, read under the session lock.
pub fn trash_with_folder(home: &Path, id: &str) -> Result<PathBuf> {
    relocate(home, id).map(|(_, cwd)| cwd)
}

/// Move a closed session directory into `$FREEHANDS_HOME/trash/`.
pub fn trash(home: &Path, id: &str) -> Result<()> {
    relocate(home, id).map(drop)
}

/// Permanently delete a closed session directory without removing shared snapshots.
pub fn remove(home: &Path, id: &str) -> Result<()> {
    // Detach under lock before recursively deleting. Never remove shared snapshots.
    let (dir, _) = relocate(home, id)?;
    fs::remove_dir_all(&dir).with_context(|| format!("Could not remove {}", dir.display()))
}

/// Browse an explicit repository scope without widening --continue or ACP loading.
pub fn browse_paths<'a>(
    home: &Path,
    paths: impl IntoIterator<Item = &'a Path>,
) -> Result<Vec<Meta>> {
    let paths = paths.into_iter().collect::<std::collections::HashSet<_>>();
    let mut rows: Vec<_> = matching(home, None, "")?
        .filter(|m| paths.contains(m.cwd.as_path()))
        .map(|m| m.with_title(home))
        .filter(|m| m.calls > 0 || !m.title.is_empty())
        .collect();
    rows.sort_by_key(|m| std::cmp::Reverse(m.updated));
    Ok(rows)
}

#[cfg(all(test, unix))]
#[test]
fn management_lock_releases_even_if_an_unrelated_descriptor_survives() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let mut session = Session::open(
        home,
        home,
        super::Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    session.rename("Mine")?;
    let id = session.meta.id.clone();
    drop(session);

    let (dir, guard, _) = locked(home, &id)?;
    // Simulate a concurrent fork retaining the descriptor until exec.
    let _descriptor = guard.0.try_clone()?;
    assert!(trash(home, &id).is_err());
    write_title(&dir, "Revised", None)?;
    drop(guard);
    assert_eq!(resolve(home, &id)?.title, "Revised");
    trash(home, &id)?;
    Ok(())
}
