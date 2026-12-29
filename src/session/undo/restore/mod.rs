//! Reverse each selected turn in newest-first order. A later edit can be
//! retained only if Git can merge the inverse patch cleanly into today's file.
use super::{
    Context, Deserialize, Diff, Entry, HashMap, Path, Result, Serialize, Session, Snapshots,
    ensure, entries, fs, now, resolved, storage, valid_id,
};

mod plan;
pub(super) use plan::same_folder;
mod partial;
mod selective;

/// Selective undo handle targeting one file at a command or turn checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Restore {
    #[serde(default)]
    pub(super) local_only: bool,
    pub(super) turn: String,
    pub(super) before: String,
    pub(super) after: String,
    pub(super) status: char,
    /// Workspace-relative file path covered by this restore action.
    pub path: String,
}
/// Display update after a completed undo. A turn, a file within a
/// turn, or one command's version of that file (never a path alone).
#[derive(Debug, Serialize, Deserialize)]
pub struct Rejection {
    turn: String,
    path: Option<String>,
    command: Option<String>,
    // Large replacement patches live in the journal's ordinary diff sidecars.
    #[serde(skip)]
    /// Remaining diff for the turn after undoing a single file edit, if any.
    pub remaining: Option<Diff>,
}
impl Rejection {
    /// Return whether this rejection supersedes the selective restore `r`.
    pub fn covers(&self, r: &Restore) -> bool {
        self.turn == r.turn
            && self.path.as_ref().is_none_or(|p| p == &r.path)
            && self.command.as_ref().is_none_or(|id| id == &r.before)
    }
    /// Commit hash of the turn associated with this rejection.
    pub fn turn(&self) -> &str {
        &self.turn
    }
}
pub(super) fn valid(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\u{fffd}', '\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|s| !s.is_empty() && !s.eq_ignore_ascii_case(".git") && !s.ends_with(['.', ' ']))
}
#[derive(Clone, PartialEq)]
enum Version {
    Missing,
    Object { mode: String, id: String },
    Merged(Vec<u8>),
}
// Git's stat cache describes the staged checkout *before* rename. A ctime
// change can look dirty, while a same-size edit can also look clean. Guard
// compensation with the bytes actually installed (including CRLF/filters).
#[derive(PartialEq)]
pub(super) enum Installed {
    File(fs::Permissions, [u8; 32]),
    Link(std::path::PathBuf),
}

pub(super) fn installed(path: &Path) -> Result<Option<Installed>> {
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if meta.is_symlink() {
        return Ok(Some(Installed::Link(fs::read_link(path)?)));
    }
    ensure!(meta.is_file(), "Not a regular file");
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "Not a regular file");
    let hash = crate::session::document::fingerprint(&mut file, None)?;
    Ok(Some(Installed::File(metadata.permissions(), hash)))
}

/// Planned per-file action inside an undo [`Plan`].
#[derive(PartialEq)]
pub struct Step {
    /// Workspace-relative path to restore or remove.
    pub path: String,
    /// Diff status character (`A`, `D`, or `M`).
    pub status: char,
    /// True if later edits overlapped and require forced overwrite.
    pub conflict: bool,
    /// True if later non-overlapping edits were preserved via three-way merge.
    pub kept: bool,
    current: Version,
    result: Version,
    source: String,
}
/// Verified dry-run plan for undoing one or more recent turns.
pub struct Plan {
    now: String,
    /// Per-file actions that will be applied on confirmation.
    pub steps: Vec<Step>,
    start: String,
    /// Prompt label of the earliest turn being undone.
    pub label: String,
}
impl Plan {
    /// Build a journal [`Rejection`] covering the turn targeted by this plan.
    pub fn rejection(&self) -> Rejection {
        Rejection {
            turn: self.start.clone(),
            path: None,
            command: None,
            remaining: None,
        }
    }
    /// Iterate over workspace paths that have overlapping later edits.
    pub fn conflicts(&self) -> impl Iterator<Item = &str> {
        self.steps
            .iter()
            .filter(|s| s.conflict)
            .map(|s| s.path.as_str())
    }
}

impl Snapshots {
    pub(super) fn check_path(&self, path: &str) -> Result<()> {
        ensure!(valid(path), "Unsafe restore path: {path:?}");
        let target = self.root.join(path);
        let mut at = self.root.clone();
        for part in path.split('/') {
            at.push(part);
            let m = match at.symlink_metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(e.into()),
            };
            if at != target {
                ensure!(
                    m.is_dir() && resolved(&at)? == at,
                    "Unsafe parent of {path}"
                );
            }
            if m.is_dir() {
                match at.join(".git").symlink_metadata() {
                    Ok(_) => {
                        anyhow::bail!("Cannot restore: nested Git repository at {}", at.display())
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
                // Never recursively delete a directory: it may include a nested
                // repo, an unreadable child, or data absent from the snapshot.
                ensure!(
                    at != target,
                    "Cannot replace directory at {path}; check for a nested Git repository"
                );
            }
        }
        Ok(())
    }
    pub(super) async fn apply(&self, plan: &Plan, force: bool) -> Result<()> {
        if !force && let Some(path) = plan.conflicts().next() {
            anyhow::bail!("{path} changed in the same places. Nothing was restored.")
        }
        // Preflight all files (including ignored files at a deleted path)
        // before changing any. Use literal pathspecs even for [glob] names.
        for step in &plan.steps {
            self.check_path(&step.path)?;
            let target = self.root.join(&step.path);
            if step.current == Version::Missing {
                ensure!(
                    matches!(target.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
                    "Path already exists: {}",
                    step.path
                );
            }
        }
        // `plan` committed the worktree into our private index. Refuse any
        // new writes observed since then, including while preparing merges.
        for chunk in plan.steps.chunks(200) {
            let mut args = vec![
                "--literal-pathspecs",
                "diff-files",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--",
            ];
            args.extend(chunk.iter().map(|s| s.path.as_str()));
            self.bytes(&args)
                .await
                .context("Files changed while preparing undo. Review again.")?;
        }
        let mut written: Vec<(&Step, Option<Installed>)> = Vec::new();
        for (index, step) in plan.steps.iter().enumerate() {
            // No later step can fail after the last (or only) publication.
            let guard = index + 1 < plan.steps.len();
            let result = self.install(step, &step.result, &step.source, guard).await;
            if let Err(error) = result {
                // Never restore unrelated paths. Compensate in reverse order,
                // using the preflight tree rather than the undo target.
                let mut failed = Vec::new();
                for (previous, expected) in written.into_iter().rev() {
                    let rollback = async {
                        self.check_path(&previous.path)?;
                        let path = self.root.join(&previous.path);
                        ensure!(installed(&path)? == expected, "Concurrent change");
                        self.install(previous, &previous.current, &plan.now, false)
                            .await
                    }
                    .await;
                    if let Err(e) = rollback {
                        failed.push(format!("{}: {e}", previous.path));
                    }
                }
                if !failed.is_empty() {
                    return Err(error.context(format!(
                        "Incomplete rollback; recovery snapshot {}: {}",
                        plan.now,
                        failed.join(", ")
                    )));
                }
                return Err(error);
            }
            written.push((step, result?));
        }
        Ok(())
    }

    async fn install(
        &self,
        step: &Step,
        version: &Version,
        source: &str,
        guard: bool,
    ) -> Result<Option<Installed>> {
        let mut expected = None;
        let target = self.root.join(&step.path);
        match version {
            Version::Missing => {
                fs::remove_file(&target)?;
                for parent in target.ancestors().skip(1) {
                    if parent == self.root || fs::remove_dir(parent).is_err() {
                        break;
                    }
                }
            }
            Version::Merged(bytes) => {
                use std::io::Write;
                let mode = target.symlink_metadata()?;
                ensure!(mode.is_file(), "Not a regular file");
                if guard {
                    use sha2::{Digest, Sha256};
                    expected = Some(Installed::File(
                        mode.permissions(),
                        Sha256::digest(bytes).into(),
                    ));
                }
                storage::replace(&target, |f| {
                    f.write_all(bytes)?;
                    f.set_permissions(mode.permissions())?;
                    Ok(())
                })?;
            }
            Version::Object { .. } => {
                // Checkout can unlink the old file *before* reading its blob.
                // Materialize it on the same filesystem, including Git's mode,
                // symlink and line-ending handling. Publish only on success.
                let parent = target.parent().context("Missing restore parent")?;
                let existing = parent
                    .ancestors()
                    .find(|p| p.is_dir())
                    .context("Missing workspace")?;
                let stage = tempfile::tempdir_in(existing)?;
                super::git::run(
                    stage.path(),
                    Some(self),
                    &["--literal-pathspecs", "checkout", source, "--", &step.path],
                )
                .await
                .with_context(|| format!("Restore checkout failed for {}", step.path))?;
                self.check_path(&step.path)?;
                fs::create_dir_all(parent)?;
                let staged = stage.path().join(&step.path);
                if guard {
                    expected = Some(installed(&staged)?.context("Missing staged checkout")?);
                }
                fs::rename(staged, &target)?;
            }
        }
        Ok(expected)
    }
    /// Compute a dry-run undo [`Plan`] starting from checkpoint `from`, or the latest turn.
    pub async fn preview(&self, from: Option<&str>) -> Result<Plan> {
        let _lock = self.lock().await?;
        let list = entries(&self.session)?;
        let at = match from {
            Some(id) => list.iter().position(|e| e.commit == id),
            None => list.len().checked_sub(1),
        }
        .context("Nothing to undo in this session")?;
        self.plan(&list[at..], &[]).await
    }
    /// Apply a previously previewed undo [`Plan`], returning recovery info if conflicts were overwritten.
    pub async fn undo(&self, preview: &Plan, force: bool) -> Result<Option<Recovery>> {
        let _lock = self.lock().await?;
        let mut list = entries(&self.session)?;
        let at = list
            .iter()
            .position(|e| e.commit == preview.start)
            .context("No such checkpoint")?;
        let plan = self.plan(&list[at..], &[]).await?;
        ensure!(
            plan.steps == preview.steps,
            "Files changed since confirmation. Review again."
        );
        self.apply(&plan, force).await?;
        list.truncate(at);
        self.save(&list)?;
        let paths: Vec<_> = plan.conflicts().map(str::to_owned).collect();
        if paths.is_empty() {
            return Ok(None);
        }
        Ok(Some(Recovery {
            before: plan.now,
            after: self.commit("after forced restore").await?,
            paths,
        }))
    }
}

/// Snapshot reference allowing overwritten conflicting files to be put back after a forced undo.
pub struct Recovery {
    before: String,
    after: String,
    /// Workspace-relative paths overwritten by a forced undo.
    pub paths: Vec<String>,
}
impl Recovery {
    /// Restore the conflicting files overwritten during a forced undo.
    pub async fn put_back(&self, repo: &Snapshots) -> Result<()> {
        let _lock = repo.lock().await?;
        let e = Entry {
            evidence: None,
            commit: self.before.clone(),
            label: String::new(),
            ignored: Default::default(),
            time: now(),
            end: Some(self.after.clone()),
            owner: String::new(),
            end_time: Some(now()),
        };
        let plan = repo.plan(&[e], &self.paths).await?;
        repo.apply(&plan, false).await
    }
}

impl Snapshots {
    // Use the same all-path preflight as Undo, but do not truncate the turn index:
    // the index follows the session to the destination checkout.
    pub(super) async fn restore_base(&self, base: &str, now: &str, paths: &[String]) -> Result<()> {
        let names = paths.iter().map(String::as_str).collect::<Vec<_>>();
        let mut from = self.tree(now, &names).await?;
        let mut to = self.tree(base, &names).await?;
        let steps = paths
            .iter()
            .map(|path| Step {
                path: path.clone(),
                status: 'M',
                conflict: false,
                kept: false,
                current: from.remove(path).unwrap_or(Version::Missing),
                result: to.remove(path).unwrap_or(Version::Missing),
                source: base.into(),
            })
            .collect();
        self.apply(
            &Plan {
                now: now.into(),
                steps,
                start: base.into(),
                label: "worktree transfer".into(),
            },
            false,
        )
        .await
    }
}
