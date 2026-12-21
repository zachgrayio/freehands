//! Fast path for Bash command checkpoints. Turn creation still uses Git to
//! initialize the private repository independently of the project index.
use super::{Context, Path, Result, Snapshots, ensure, git};
use git2::{Delta, FileMode, Index, Oid, Repository, RepositoryOpenFlags, Signature, Tree};

pub(super) enum Boundary {
    Before,
    Preview(String),
    After(String),
}

impl Boundary {
    fn label(&self) -> Option<&'static str> {
        match self {
            Self::Before => Some("before command"),
            Self::After(_) => Some("after command"),
            Self::Preview(_) => None,
        }
    }
}

struct Prepared {
    db: Repository,
    index: Option<Index>,
    parent: Oid,
    tree: Oid,
}

impl Snapshots {
    pub(super) async fn command_tree(
        &self,
        phase: Boundary,
    ) -> Result<(crate::storage::LockGuard, String)> {
        use std::sync::atomic::Ordering::Relaxed;
        ensure!(
            self.timeouts.load(Relaxed) < 2,
            "Undo is off for this session after two checkpoint timeouts"
        );
        let lock = self.lock().await?;
        let snapshots = self.clone();
        // Preparation writes immutable objects only. Keep the lock on the
        // caller, and never publish an abandoned index or advance HEAD.
        // git2::Index is thread-affine. Send the lock (not the index) to
        // that same worker only once preparation has met its deadline.
        let (ready, prepared) = tokio::sync::oneshot::channel();
        let (publish, permit) = tokio::sync::oneshot::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let tree = snapshots.prepare_tree().ok();
            ready.send(()).ok()?;
            let lock = permit.blocking_recv().ok()?;
            let result = tree.map(|p| p.publish(&phase));
            Some((lock, phase, result))
        });
        tokio::time::timeout(git::TIMEOUT, prepared)
            .await
            .inspect_err(|_| {
                self.timeouts.fetch_add(1, Relaxed);
            })
            .context("Snapshot took longer than 30s")??;
        publish
            .send(lock)
            .map_err(|_| anyhow::anyhow!("Snapshot worker stopped"))?;
        let (lock, phase, result) = worker.await?.context("Snapshot preparation stopped")?;
        self.timeouts.store(0, Relaxed);
        if let Some(id) = result {
            return Ok((lock, id?.to_string()));
        }
        let id = if let Some(label) = phase.label() {
            self.commit(label).await?
        } else {
            self.stage().await?;
            self.git(&["write-tree"]).await?.trim().to_owned()
        };
        Ok((lock, id))
    }

    pub(super) fn workspace_db(&self) -> Result<Repository> {
        let db = Repository::open_ext(
            &self.git,
            RepositoryOpenFlags::NO_SEARCH | RepositoryOpenFlags::NO_DOTGIT,
            std::iter::empty::<&Path>(),
        )?;
        db.set_workdir(&self.root, false)?;
        Ok(db)
    }

    fn prepare_tree(&self) -> Result<Prepared> {
        let db = self.workspace_db()?;
        let parent = db.head()?.peel_to_commit()?;
        let mut index = db.index()?;
        ensure!(!index.has_conflicts());
        ensure!(!self.ignore_case || db.config()?.get_bool("core.ignorecase")?);
        let mut opts = git2::DiffOptions::new();
        opts.include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_unreadable(true)
            .include_typechange(true);
        let changes = db.diff_index_to_workdir(Some(&index), Some(&mut opts))?;
        for delta in changes.deltas() {
            let name = delta.new_file().path().context("Invalid snapshot path")?;
            ensure!(delta.old_file().mode() != FileMode::Commit);
            match delta.status() {
                Delta::Deleted => index.remove_path(name)?,
                Delta::Untracked | Delta::Modified | Delta::Typechange => {
                    // Let Git handle links, nested repos, and persistent literal
                    // exclusions for newly discovered files larger than 1 MiB.
                    let meta = self.root.join(name).symlink_metadata()?;
                    ensure!(meta.is_file());
                    ensure!(delta.status() != Delta::Untracked || meta.len() <= 1 << 20);
                    for attr in ["filter", "working-tree-encoding"] {
                        let value =
                            db.get_attr_bytes(name, attr, git2::AttrCheckFlags::default())?;
                        ensure!(value.is_none());
                    }
                    index.add_path(name)?;
                }
                status => anyhow::bail!("Unsupported snapshot change: {status:?}"),
            }
        }
        let dirty = changes.deltas().len() != 0;
        drop(changes);
        // Include changes already staged by an earlier live preview, even
        // when the worktree is now identical to the private index.
        let tree = updated_tree(&db, &mut index, &parent.tree()?)?;
        let parent_id = parent.id();
        drop(parent);
        Ok(Prepared {
            db,
            index: dirty.then_some(index),
            parent: parent_id,
            tree,
        })
    }
}

impl Prepared {
    fn publish(self, phase: &Boundary) -> Result<Oid> {
        let parent = self.db.find_commit(self.parent)?;
        if let Some(mut index) = self.index {
            index.write()?;
        }
        // A command start must be distinct from its turn for selective undo.
        // Reuse that start only if no other session advanced HEAD in between.
        if let Boundary::After(from) | Boundary::Preview(from) = phase
            && parent.tree_id() == self.tree
            && *from == self.parent.to_string()
        {
            return Ok(self.parent);
        }
        let Some(label) = phase.label() else {
            return Ok(self.tree);
        };
        let who = Signature::now("freehands", "freehands@localhost")?;
        let tree = self.db.find_tree(self.tree)?;
        Ok(self
            .db
            .commit(Some("HEAD"), &who, &who, label, &tree, &[&parent])?)
    }
}

fn updated_tree(db: &Repository, index: &mut Index, base: &Tree<'_>) -> Result<Oid> {
    let delta = db.diff_tree_to_index(Some(base), Some(index), None)?;
    if delta.deltas().len() == 0 {
        return Ok(base.id());
    }
    // Update only the affected branches for small edits. The full index
    // writer also handles additions, removals, mode changes and renames.
    if delta.deltas().len() > 256
        || delta
            .deltas()
            .any(|d| d.status() != Delta::Modified || d.old_file().mode() != d.new_file().mode())
    {
        return Ok(index.write_tree()?);
    }
    let mut updates = git2::build::TreeUpdateBuilder::new();
    for d in delta.deltas() {
        let file = d.new_file();
        updates.upsert(
            file.path().context("Invalid snapshot path")?,
            file.id(),
            file.mode(),
        );
    }
    Ok(updates.create_updated(db, base)?)
}
