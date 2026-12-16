//! Reverse each selected turn in newest-first order. A later edit can be
//! retained only if Git can merge the inverse patch cleanly into today's file.
use super::*;
use std::collections::BTreeMap;

mod plan;
mod selective;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Restore {
    pub(super) turn: String,
    pub(super) before: String,
    pub(super) after: String,
    pub(super) status: char,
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
    pub remaining: Option<Diff>,
}
impl Rejection {
    pub fn covers(&self, r: &Restore) -> bool {
        self.turn == r.turn
            && self.path.as_ref().is_none_or(|p| p == &r.path)
            && self.command.as_ref().is_none_or(|id| id == &r.before)
    }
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
use Version::*;
#[derive(PartialEq)]
pub struct Step {
    pub path: String,
    pub status: char,
    pub conflict: bool,
    pub kept: bool,
    current: Version,
    result: Version,
    source: String,
}
pub struct Plan {
    now: String,
    pub steps: Vec<Step>,
    start: String,
    pub label: String,
}
impl Plan {
    pub fn rejection(&self) -> Rejection {
        Rejection {
            turn: self.start.clone(),
            path: None,
            command: None,
            remaining: None,
        }
    }
    pub fn conflicts(&self) -> impl Iterator<Item = &str> {
        self.steps
            .iter()
            .filter(|s| s.conflict)
            .map(|s| s.path.as_str())
    }
}

impl Snapshots {
    fn check_path(&self, path: &str) -> Result<()> {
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
            if step.current == Missing {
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
        let mut checkout = BTreeMap::<&str, Vec<&str>>::new();
        for step in &plan.steps {
            let target = self.root.join(&step.path);
            match &step.result {
                Missing => {
                    fs::remove_file(&target)?;
                    for parent in target.ancestors().skip(1) {
                        if parent == self.root || fs::remove_dir(parent).is_err() {
                            break;
                        }
                    }
                }
                Merged(bytes) => {
                    use std::io::Write;
                    let mode = target.symlink_metadata()?;
                    ensure!(mode.is_file(), "Not a regular file");
                    storage::replace(&target, |f| {
                        f.write_all(bytes)?;
                        f.set_permissions(mode.permissions())?;
                        Ok(())
                    })?;
                }
                Object { .. } => checkout.entry(&step.source).or_default().push(&step.path),
            }
        }
        for (id, paths) in checkout {
            for chunk in paths.chunks(200) {
                let mut args = vec!["--literal-pathspecs", "checkout", id, "--"];
                args.extend_from_slice(chunk);
                self.git(&args).await?;
            }
        }
        Ok(())
    }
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

pub struct Recovery {
    before: String,
    after: String,
    pub paths: Vec<String>,
}
impl Recovery {
    pub async fn put_back(&self, repo: &Snapshots) -> Result<()> {
        let _lock = repo.lock().await?;
        let e = Entry {
            commit: self.before.clone(),
            label: String::new(),
            time: now(),
            end: Some(self.after.clone()),
            owner: String::new(),
            end_time: Some(now()),
        };
        let plan = repo.plan(&[e], &self.paths).await?;
        repo.apply(&plan, false).await
    }
}
