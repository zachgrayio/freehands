//! Compare project trees at workspace boundaries. Only transfer the paths that
//! actually moved from the old Git version to the new one into the review base.
use super::{Context, Result, Snapshots};
use git2::{Index, Oid, Repository, Tree};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

struct Head {
    id: Oid,
    branch: Option<String>,
    merge: Option<Oid>,
}

impl Head {
    fn read(project: &Repository) -> Option<Self> {
        let head = project.head().ok()?;
        Some(Self {
            id: head.target()?,
            // Only a single, full-length second parent is supported. A linked
            // worktree's MERGE_HEAD lives in its own Git directory.
            merge: std::fs::read_to_string(project.path().join("MERGE_HEAD"))
                .ok()
                .filter(|s| matches!(s.trim().len(), 40 | 64))
                .and_then(|s| super::oid(s.trim()).ok()),
            branch: head
                .is_branch()
                .then(|| head.shorthand().ok().map(str::to_owned))
                .flatten(),
        })
    }
    fn label(&self) -> String {
        let short = &self.id.to_string()[..7];
        self.branch
            .as_ref()
            .map_or_else(|| short.into(), |b| format!("{b} · {short}"))
    }
}

// A --no-commit merge changes files now and HEAD later. Do not move the
// review base until the matching two-parent commit actually exists.
struct PendingMerge {
    staged: String,
    paths: Vec<PathBuf>,
    external: bool,
}

fn index_item(index: &Index, path: &Path) -> Option<(Oid, i32)> {
    index.get_path(path, 0).map(|e| (e.id, e.mode as i32))
}

impl PendingMerge {
    fn capture(
        repo: &Snapshots,
        project: &Repository,
        parents: (Oid, Oid),
        from: &str,
        end: &str,
        external: bool,
    ) -> Result<(Self, Movement)> {
        let db = Repository::open_bare(&repo.git)?;
        // Temporary, read-only access only for this merge calculation.
        // Never persist alternates in the snapshot database.
        let objects = project.commondir().join("objects");
        db.odb()?
            .add_disk_alternate(objects.to_str().context("Invalid project object path")?)?;
        let ours = db.find_commit(parents.0)?;
        let theirs = db.find_commit(parents.1)?;
        let expected = db.merge_commits(&ours, &theirs, None)?;
        let index = project.index()?;
        let original = ours.tree()?;
        let before = tree(&db, from)?;
        let staged = tree(&db, end)?;
        let workdir = super::resolved(project.workdir().context("Bare project")?)?;
        let prefix = repo.root.strip_prefix(workdir)?;
        let delta = db.diff_tree_to_tree(Some(&before), Some(&staged), None)?;
        let mut paths = Vec::new();
        let mut change = Movement::default();
        for d in delta.deltas() {
            let path = d.new_file().path().context("Missing path")?;
            let full = prefix.join(path);
            let old = item(&original, &full)?;
            let merged = index_item(&expected, &full);
            // Missing stage zero can mean a conflict, not a deletion.
            let conflict = (1..=3).any(|stage| {
                expected.get_path(&full, stage).is_some() || index.get_path(&full, stage).is_some()
            });
            if !conflict && old == merged {
                continue;
            }
            change
                .affected
                .insert(path.to_str().context("Non-UTF8 path")?.to_owned());
            if !conflict
                && item(&before, path)? == old
                && item(&staged, path)? == merged
                && index_item(&index, &full) == merged
            {
                paths.push(path.to_owned());
            } else if !conflict && item(&staged, path)? != merged {
                change
                    .mixed
                    .insert(path.to_str().context("Non-UTF8 path")?.to_owned());
            }
        }
        change.git_only = !paths.is_empty() && paths.len() == delta.deltas().len();
        Ok((
            Self {
                staged: end.into(),
                paths,
                external,
            },
            change,
        ))
    }
}

pub(super) struct Tracker {
    last: String,
    head: Option<Head>,
    pending: Option<PendingMerge>,
    pub base: String,
    pub updates: Vec<GitUpdate>,
}

/// Read-only, immutable private snapshot range. Never resolve a live branch on replay.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GitUpdate {
    /// Branch and abbreviated project commit IDs, for the Git change header.
    pub title: String,
    before: String,
    after: String,
}

impl Tracker {
    pub fn new(repo: &Snapshots, start: &str) -> Self {
        Self {
            head: Repository::discover(&repo.root)
                .ok()
                .and_then(|db| Head::read(&db)),
            pending: None,
            last: start.into(),
            base: start.into(),
            updates: vec![],
        }
    }
    pub fn moved(&self, repo: &Snapshots) -> bool {
        self.head.as_ref().is_some_and(|prev| {
            Repository::discover(&repo.root)
                .ok()
                .and_then(|db| Head::read(&db))
                .is_none_or(|head| head.id != prev.id || head.merge != prev.merge)
        })
    }
    // Called with the private repository lock held, including between commands.
    pub fn advance(&mut self, repo: &Snapshots, end: &str, external: bool) -> Result<Movement> {
        let project = Repository::discover(&repo.root).ok();
        let new = project.as_ref().and_then(Head::read);
        let old = std::mem::replace(&mut self.head, new);
        let from = std::mem::replace(&mut self.last, end.into());
        let pending = self.pending.take();
        let (Some(old), Some(new), Some(project)) = (old, &self.head, project) else {
            return Ok(Movement::default());
        };
        if old.id == new.id {
            if old.merge == new.merge {
                self.pending = pending;
            } else if let (None, Some(other)) = (old.merge, new.merge) {
                // Detection is optional. Missing alternates or unsupported Git
                // indexes must not break normal command attribution.
                if let Ok((merge, change)) =
                    PendingMerge::capture(repo, &project, (old.id, other), &from, end, external)
                {
                    self.pending = Some(merge);
                    return Ok(change);
                }
            } else if let Some(merge) = pending {
                // An abort restores these paths without moving HEAD. Don't
                // advertise that reversal as a new edit or grant it Undo.
                let mut change = Movement::default();
                for path in merge.paths {
                    change.affected.insert(path.to_string_lossy().into_owned());
                }
                return Ok(change);
            }
            return Ok(Movement::default());
        }
        if from == end && pending.is_none() {
            return Ok(Movement::default());
        }
        let db = Repository::open_bare(&repo.git)?;
        let before = tree(&db, &from)?;
        let after = tree(&db, end)?;
        let base = tree(&db, &self.base)?;
        let old_tree = project.find_commit(old.id)?.tree()?;
        let commit = project.find_commit(new.id)?;
        let new_tree = commit.tree()?;
        let workdir = super::resolved(project.workdir().context("Bare project")?)?;
        let prefix = repo.root.strip_prefix(workdir)?;
        let mut change = Movement::default();
        let completing = pending.filter(|_| {
            new.merge.is_none()
                && commit.parent_count() == 2
                && commit.parent_id(0).ok() == Some(old.id)
                && commit.parent_id(1).ok() == old.merge
        });
        let mut incoming = Vec::new();
        let mut exposed = Vec::new();
        let delta = db.diff_tree_to_tree(Some(&before), Some(&after), None)?;
        let mut rules = std::collections::HashMap::new();
        for d in delta.deltas() {
            let path = d.new_file().path().context("Missing path")?;
            let name = path.to_str().context("Non-UTF8 path")?;
            let full = prefix.join(path);
            let a = item(&old_tree, &full)?;
            let b = item(&new_tree, &full)?;
            if a != b {
                // A compound operation or dirty overlap must not grant Undo.
                change.affected.insert(name.to_owned());
                if item(&after, path)? != b {
                    change.mixed.insert(name.to_owned());
                }
                if completing.is_none()
                    && item(&before, path)? == a
                    && item(&after, path)? == b
                    && item(&base, path)? == a
                {
                    incoming.push(path.to_owned());
                }
            } else if a.is_none()
                && d.status() == git2::Delta::Added
                && item(&base, path)?.is_none()
                && previously_ignored(&project, &old_tree, &new_tree, &full, &mut rules)?
            {
                // A checkout may expose pre-existing untracked IDE files. Do not
                // present their contents as either Git patches or local writes.
                exposed.push(path.to_owned());
                change.affected.insert(name.to_owned());
            }
        }
        change.git_only =
            !change.affected.is_empty() && incoming.len() + exposed.len() == delta.deltas().len();
        change.reported_mixed = completing.is_none() && !change.mixed.is_empty();
        let staged;
        let (source, external) = if let Some(merge) = completing {
            // The commit often has no worktree delta. Only the original clean
            // paths can qualify, never a resolution written during commit.
            staged = tree(&db, &merge.staged)?;
            for path in merge.paths {
                let full = prefix.join(&path);
                if item(&base, &path)? == item(&old_tree, &full)?
                    && item(&staged, &path)? == item(&new_tree, &full)?
                {
                    incoming.push(path);
                }
            }
            (&staged, merge.external)
        } else {
            (&after, external)
        };
        if !incoming.is_empty() || change.reported_mixed {
            // Only clean incoming changes advance the Undo baseline. For review,
            // include mixed paths as they changed during this Git command, not
            // earlier edits or unrelated files changed by the same command.
            let next = if incoming.is_empty() {
                self.base.clone()
            } else {
                overlay(&db, &self.base, source, &incoming)?
            };
            let (before, after) = if change.reported_mixed {
                incoming.extend(change.mixed.iter().map(PathBuf::from));
                let shown = overlay(&db, &from, source, &incoming)?;
                (from, shown)
            } else {
                (self.base.clone(), next.clone())
            };
            let label = if old.branch == new.branch {
                format!("{} → {:.7}", old.label(), new.id.to_string())
            } else {
                format!("{} → {}", old.label(), new.label())
            };
            let source = if external {
                "External Git update"
            } else {
                "Git"
            };
            self.updates.push(GitUpdate {
                title: format!("{source} · {label}"),
                before,
                after,
            });
            self.base = next;
        }
        if !exposed.is_empty() {
            self.base = overlay(&db, &self.base, &after, &exposed)?;
        }
        Ok(change)
    }
}

#[derive(Default)]
pub(super) struct Movement {
    pub affected: BTreeSet<String>,
    pub mixed: BTreeSet<String>,
    pub reported_mixed: bool,
    pub git_only: bool,
}

fn tree<'a>(db: &'a Repository, id: &str) -> Result<Tree<'a>> {
    Ok(db.find_commit(super::oid(id)?)?.tree()?)
}
fn item(t: &Tree<'_>, path: &Path) -> Result<Option<(Oid, i32)>> {
    match t.get_path(path) {
        Ok(e) if e.kind() == Some(git2::ObjectType::Tree) => Ok(None),
        Ok(e) => Ok(Some((e.id(), e.filemode_raw()))),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// Use a detached index. Neither the project's nor the snapshotter's staging
// area may be modified by deriving a baseline for review and restore.
fn overlay(
    db: &Repository,
    base: &str,
    after: &Tree<'_>,
    paths: &[std::path::PathBuf],
) -> Result<String> {
    let parent = db.find_commit(super::oid(base)?)?;
    let mut index = Index::new_ext(db.object_format())?;
    index.read_tree(&parent.tree()?)?;
    let mut src = Index::new_ext(db.object_format())?;
    src.read_tree(after)?;
    for path in paths {
        if index.get_path(path, 0).is_some() {
            index.remove(path, 0)?;
        }
    }
    for path in paths {
        if let Some(entry) = src.get_path(path, 0) {
            index.add(&entry)?;
        }
    }
    let tree = db.find_tree(index.write_tree_to(db)?)?;
    let who = git2::Signature::now("freehands", "freehands@localhost")?;
    let id = db.commit(None, &who, &who, "Git review baseline", &tree, &[&parent])?;
    db.reference(
        &format!("refs/freehands/baselines/{id}"),
        id,
        false,
        "preserve Git review baseline",
    )
    .or_else(|e| {
        if e.code() == git2::ErrorCode::Exists {
            db.find_reference(&format!("refs/freehands/baselines/{id}"))
        } else {
            Err(e)
        }
    })?;
    Ok(id.to_string())
}

fn previously_ignored(
    project: &Repository,
    old: &Tree<'_>,
    new: &Tree<'_>,
    path: &Path,
    rules: &mut std::collections::HashMap<std::path::PathBuf, Option<ignore::gitignore::Gitignore>>,
) -> Result<bool> {
    for dir in path.ancestors().skip(1) {
        let rule = dir.join(".gitignore");
        if !rules.contains_key(dir) {
            let mut matcher = None;
            if let Some((id, _)) = item(old, &rule)?
                && item(new, &rule)? != item(old, &rule)?
            {
                let blob = project.find_blob(id)?;
                let mut builder = ignore::gitignore::GitignoreBuilder::new("");
                for line in String::from_utf8_lossy(blob.content()).lines() {
                    builder.add_line(None, line)?;
                }
                matcher = Some(builder.build()?);
            }
            rules.insert(dir.to_owned(), matcher);
        }
        if let Some(matcher) = &rules[dir] {
            let matched = matcher.matched_path_or_any_parents(path.strip_prefix(dir)?, false);
            if !matched.is_none() {
                return Ok(matched.is_ignore());
            }
        }
    }
    Ok(false)
}

impl GitUpdate {
    /// Load the saved patch when its report becomes visible. The journal
    /// contains IDs, not workspace paths or a copy of the incoming tree.
    pub async fn patch(&self, session: &Path) -> Result<std::sync::Arc<String>> {
        let meta: crate::session::Meta =
            serde_json::from_slice(&std::fs::read(session.join("session.json"))?)?;
        let repo = Snapshots::for_workspace(
            super::resolved(&meta.cwd)?,
            super::resolved(session)?,
            Default::default(),
        )?;
        Ok(repo.diff(&self.before, &self.after, None, "").await?.text)
    }
}
