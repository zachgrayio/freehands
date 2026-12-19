//! Compare project trees at workspace boundaries. Only transfer the paths that
//! actually moved from the old Git version to the new one into the review base.
use super::{Context, Result, Snapshots};
use git2::{Index, Oid, Repository, Tree};
use std::{collections::BTreeSet, path::Path};

struct Head {
    id: Oid,
    branch: Option<String>,
}

impl Head {
    fn read(project: &Repository) -> Option<Self> {
        let head = project.head().ok()?;
        Some(Self {
            id: head.target()?,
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

pub(super) struct Tracker {
    last: String,
    head: Option<Head>,
    pub base: String,
    pub updates: Vec<GitUpdate>,
}

/// Read-only, immutable private snapshot range. Never resolve a live branch on replay.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GitUpdate {
    /// Branch and abbreviated project commit IDs, for the collapsed header.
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
                .is_none_or(|head| head.id != prev.id)
        })
    }
    // Called with the private repository lock held, including between commands.
    pub fn advance(&mut self, repo: &Snapshots, end: &str, external: bool) -> Result<Movement> {
        let project = Repository::discover(&repo.root).ok();
        let new = project.as_ref().and_then(Head::read);
        let old = std::mem::replace(&mut self.head, new);
        let from = std::mem::replace(&mut self.last, end.into());
        let (Some(old), Some(new), Some(project)) = (old, &self.head, project) else {
            return Ok(Movement::default());
        };
        if old.id == new.id || from == end {
            return Ok(Movement::default());
        }
        let db = Repository::open_bare(&repo.git)?;
        let before = tree(&db, &from)?;
        let after = tree(&db, end)?;
        let base = tree(&db, &self.base)?;
        let old_tree = project.find_commit(old.id)?.tree()?;
        let new_tree = project.find_commit(new.id)?.tree()?;
        let workdir = super::resolved(project.workdir().context("Bare project")?)?;
        let prefix = repo.root.strip_prefix(workdir)?;
        let mut change = Movement::default();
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
                if item(&before, path)? == a && item(&after, path)? == b && item(&base, path)? == a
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
        if !incoming.is_empty() {
            let next = overlay(&db, &self.base, &after, &incoming)?;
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
                before: self.base.clone(),
                after: next.clone(),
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
    pub git_only: bool,
}

fn tree<'a>(db: &'a Repository, id: &str) -> Result<Tree<'a>> {
    Ok(db.find_commit(Oid::from_str(id)?)?.tree()?)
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
    let parent = db.find_commit(Oid::from_str(base)?)?;
    let mut index = Index::new()?;
    index.read_tree(&parent.tree()?)?;
    let mut src = Index::new()?;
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
    /// Load the saved patch only when its disclosure is opened. The journal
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
