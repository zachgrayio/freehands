//! Worktree moves use immutable trees, never text patches or the volatile peer view.
use super::{Session, Snapshots, entries, evidence::version, restore, storage};
use crate::workspace::worktree::{Checkout, Policy};
use anyhow::{Context, Result, bail, ensure};
use git2::{ObjectType, Oid, Repository};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    io::{BufRead, Write},
    path::Path,
};

pub(crate) struct Transfer {
    head: String,
    base: String,
    now: String,
    pub copy: Vec<String>,
    pub clean: Vec<String>,
    pub skipped: Vec<String>,
}

fn changed(db: &Repository, base: &str, now: &str) -> Result<Vec<String>> {
    let tree = |id: &str| db.find_commit(super::oid(id)?)?.tree();
    let diff = db.diff_tree_to_tree(Some(&tree(base)?), Some(&tree(now)?), None)?;
    diff.deltas()
        .map(|d| {
            let p = d
                .new_file()
                .path()
                .and_then(Path::to_str)
                .context("Expected UTF-8 path")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            ensure!(restore::valid(&p), "Invalid migration path {p}");
            Ok(p)
        })
        .collect()
}

impl Snapshots {
    pub(crate) async fn transfer(
        &self,
        base: String,
        policy: Policy,
        peered: bool,
    ) -> Result<Transfer> {
        let (_lock, now) = self.command_tree(super::Boundary::Before).await?;
        let mut plan = Transfer {
            head: base.clone(),
            base,
            now,
            copy: vec![],
            clean: vec![],
            skipped: vec![],
        };
        if policy == Policy::Clean {
            return Ok(plan);
        }
        let db = Repository::open_bare(&self.git)?;
        // Materialize only the current project tree. A synthetic root
        // checkpoint needs neither the project's history nor an alternate.
        let repo = Repository::open(&self.root)?;
        let head = repo.find_commit(super::oid(&plan.head)?)?;
        copy_objects(repo.path(), &self.git, &HashSet::from([head.tree_id()]))?;
        let signature = git2::Signature::now("Freehands", "snapshot@localhost")?;
        plan.base = db
            .commit(
                None,
                &signature,
                &signature,
                "worktree base",
                &db.find_tree(head.tree_id())?,
                &[],
            )?
            .to_string();
        let history = entries(&self.session)?;
        // A peer may already have finished before our first turn. Its WIP
        // must not become eligible for --move-all when that peer exits.
        self.verify_inactive()?;
        let (others, uncertain) = self.competing(0.)?;
        let first = history.first().map_or(plan.now.as_str(), |e| &e.commit);
        let wip = changed(&db, &plan.base, first)?
            .into_iter()
            .collect::<BTreeSet<_>>();
        // Never claim pre-session WIP left by a crash. Later cleanly
        // attributed files can still move independently.
        let alone = uncertain == 0.
            && !peered
            && others.is_empty()
            && history
                .iter()
                .all(|e| e.end.is_some() && e.evidence.is_some());
        let mut staged = git2::Status::INDEX_NEW
            | git2::Status::INDEX_MODIFIED
            | git2::Status::INDEX_DELETED
            | git2::Status::INDEX_TYPECHANGE;
        staged.insert(git2::Status::INDEX_RENAMED);
        for path in changed(&db, &plan.base, &plan.now)? {
            self.check_path(&path)?;
            let state = repo.status_file(Path::new(&path))?;
            ensure!(
                !state.is_conflicted(),
                "Resolve conflicts before moving {path}"
            );
            let peer = others
                .iter()
                .any(|e| e.end.is_none() || e.evidence.as_ref().is_none_or(|v| v.claimed(&path)));
            let mut last = version(&db, first, &path)?;
            let mut local = false;
            let mut ambiguous = peer;
            let mut gap = false;
            for e in &history {
                let before = version(&db, &e.commit, &path)?;
                gap |= last != before;
                let Some(end) = e.end.as_deref() else {
                    ambiguous = true;
                    break;
                };
                last = version(&db, end, &path)?;
                if before != last {
                    ambiguous |= e.time < uncertain;
                    if e.evidence
                        .as_ref()
                        .is_some_and(|v| v.eligible(&path) && v.claimed(&path))
                        && Some(e.owner.as_ref()) == self.session.file_name()
                    {
                        local = true;
                    } else {
                        ambiguous = true;
                    }
                }
                ambiguous |= e.evidence.as_ref().is_none_or(|v| v.excludes(&path));
            }
            gap |= last != version(&db, &plan.now, &path)?;
            let initial = wip.contains(&path);
            if initial && alone && !gap && !ambiguous && policy == Policy::Auto {
                bail!("Pre-session changes. Choose --move-all, --keep-main or --clean")
            }
            let explicit = matches!(policy, Policy::MoveAll | Policy::Keep);
            let safe = !gap && !ambiguous && if initial { alone && explicit } else { local };
            if safe || (explicit && ambiguous && local && !gap) {
                plan.copy.push(path.clone());
                if safe && policy != Policy::Keep && !state.intersects(staged) {
                    plan.clean.push(path);
                } else if !safe || state.intersects(staged) {
                    plan.skipped.push(path);
                }
            } else {
                plan.skipped.push(path);
            }
        }
        Ok(plan)
    }
}

impl Transfer {
    pub(crate) fn write(
        &self,
        from: &Snapshots,
        to: &Snapshots,
        checkout: &mut Checkout,
    ) -> Result<()> {
        let db = Repository::open_bare(&from.git)?;
        let dest = Repository::open(&to.root)?;
        let tip = dest.head()?.peel_to_commit()?.id().to_string();
        for path in &self.copy {
            to.check_path(path)?;
            ensure!(
                version(&db, &self.base, path)? == version(&dest, &tip, path)?,
                "Base revision differs at {path}; use --clean"
            );
            let target = to.root.join(path);
            let existing = target.symlink_metadata().ok();
            if version(&dest, &tip, path)?.is_none() {
                ensure!(existing.is_none(), "Unexpected file at {path}");
            }
            ensure!(
                dest.status_file(Path::new(path))
                    .map_or_else(|e| e.code() == git2::ErrorCode::NotFound, |s| s.is_empty()),
                "Target changed at {path}"
            );
            let Some((id, mode)) = version(&db, &self.now, path)? else {
                fs::remove_file(&target)?;
                checkout.record(path, None);
                continue;
            };
            let blob = db.find_blob(id)?;
            let parent = target.parent().context("No parent")?;
            fs::create_dir_all(parent)?;
            if mode == 0o120000 {
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    let tmp = tempfile::tempdir_in(parent)?;
                    let link = tmp.path().join("link");
                    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(blob.content()), &link)?;
                    fs::rename(link, &target)?;
                }
                #[cfg(not(unix))]
                bail!("Cannot transfer symlink {path} on this platform");
            } else {
                ensure!(
                    matches!(mode, 0o100644 | 0o100755),
                    "Unsupported mode for {path}"
                );
                storage::replace(&target, |f| {
                    f.write_all(blob.content())?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        f.set_permissions(fs::Permissions::from_mode(mode as u32 & 0o777))?;
                    }
                    Ok(())
                })?;
            }
            checkout.record(path, Some(id));
        }
        Ok(())
    }
    pub(crate) async fn cleanup(&self, from: &Snapshots, to: &Snapshots) -> Result<()> {
        if self.clean.is_empty() {
            return Ok(());
        }
        let _lock = from.lock().await?;
        let fresh = from.commit("verify worktree source").await?;
        let (_, materialized) = to.command_tree(super::Boundary::Before).await?;
        let snapshot = Repository::open_bare(&from.git)?;
        let copy = Repository::open_bare(&to.git)?;
        let repo = Repository::open(&from.root)?;
        ensure!(
            repo.head()?.peel_to_commit()?.id().to_string() == self.head,
            "Source HEAD changed"
        );
        let index = repo.index()?;
        for path in &self.clean {
            let expected = version(&snapshot, &self.now, path)?;
            ensure!(
                version(&snapshot, &fresh, path)? == expected
                    && version(&copy, &materialized, path)? == expected,
                "File changed during migration: {path}"
            );
            let staged = index
                .get_path(Path::new(path), 0)
                .map(|e| (e.id, e.mode as i32));
            ensure!(
                staged == version(&snapshot, &self.base, path)?,
                "Index changed during migration: {path}"
            );
        }
        from.restore_base(&self.base, &self.now, &self.clean).await
    }
}

impl Snapshots {
    // Session metadata follows the mover. Preserve its evidence in the old
    // checkout before publishing the new cwd, even when files are left behind.
    // One file per mover, no prompts, and no references to private transcript data.
    pub(crate) fn preserve_evidence(&self) -> Result<()> {
        let mut history = entries(&self.session)?;
        if history.is_empty() {
            return Ok(());
        }
        for e in &mut history {
            e.label.clear();
        }
        let path = self
            .git
            .join("departures")
            .join(self.session.file_name().context("Missing session ID")?);
        fs::create_dir_all(&path)?;
        storage::atomic(&path.join("snapshots.json"), &history)
    }
    fn references(&self) -> Result<HashSet<Oid>> {
        let mut roots = HashSet::new();
        for e in entries(&self.session)? {
            roots.insert(super::oid(&e.commit)?);
            if let Some(end) = e.end {
                roots.insert(super::oid(&end)?);
            }
            if let Some(ev) = e.evidence {
                for id in ev.references() {
                    roots.insert(super::oid(id)?);
                }
            }
        }
        let output = self.session.join("outputs");
        if output.is_dir() {
            for item in fs::read_dir(output)? {
                let item = item?;
                let name = item.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("diff-")
                    || !name.ends_with(".patch")
                    || !item.file_type()?.is_file()
                {
                    continue;
                }
                let mut header = String::new();
                std::io::BufReader::new(fs::File::open(item.path())?).read_line(&mut header)?;
                if !header.starts_with('[') {
                    continue;
                }
                let (_, actions): (String, Option<super::Checkpoints>) =
                    serde_json::from_str(&header).context("Invalid patch header")?;
                for (_, a) in actions.unwrap_or_default() {
                    for id in [&a.turn, &a.before, &a.after] {
                        roots.insert(super::oid(id)?);
                    }
                }
            }
        }
        Ok(roots)
    }
    pub(crate) async fn seed(&self, s: &Session) -> Result<Self> {
        let to = Self::new(s)?;
        let _lock = to.lock().await?;
        ensure!(
            self.git != to.git,
            "Cannot move a legacy session-specific snapshot repository"
        );
        to.commit("worktree handoff").await?;
        let roots = self.references()?;
        if roots.is_empty() {
            return Ok(to);
        }
        if let Err(err) = copy_objects(&self.git, &to.git, &roots) {
            let path = self.git.to_str().context("Invalid snapshot path")?;
            let ids = roots.iter().map(ToString::to_string).collect::<Vec<_>>();
            for chunk in ids.chunks(100) {
                let mut args = vec!["fetch", "--no-tags", "--no-write-fetch-head", path];
                args.extend(chunk.iter().map(String::as_str));
                to.git(&args)
                    .await
                    .with_context(|| format!("Snapshot object transfer failed: {err}"))?;
            }
        }
        // Imported tips are outside the destination's normal checkpoint chain.
        // Keep the roots reachable across Git pruning and later sibling moves.
        let repo = Repository::open_bare(&to.git)?;
        for id in roots {
            repo.find_commit(id)?;
            repo.reference(
                &format!("refs/freehand/import/{id}"),
                id,
                true,
                "worktree handoff",
            )?;
        }
        Ok(to)
    }
}

fn copy_objects(source: &Path, target: &Path, roots: &HashSet<Oid>) -> Result<()> {
    let src = Repository::open(source)?;
    let dst = Repository::open_bare(target)?;
    let input = src.odb()?;
    let output = dst.odb()?;
    // Write parents last. An interrupted copy must never leave an apparently
    // complete commit whose tree or blobs have not reached the destination.
    let mut pending = roots.iter().map(|&id| (id, false)).collect::<Vec<_>>();
    let mut visited = HashSet::new();
    while let Some((id, ready)) = pending.pop() {
        if !ready {
            if !visited.insert(id) || output.exists(id) {
                continue;
            }
            match input.read_header(id)?.1 {
                ObjectType::Commit => {
                    let c = src.find_commit(id)?;
                    pending.push((id, true));
                    pending.push((c.tree_id(), false));
                    pending.extend(c.parent_ids().map(|p| (p, false)));
                    continue;
                }
                ObjectType::Tree => {
                    pending.push((id, true));
                    pending.extend(
                        src.find_tree(id)?
                            .iter()
                            .filter(|e| e.filemode() != 0o160000)
                            .map(|e| (e.id(), false)),
                    );
                    continue;
                }
                ObjectType::Blob => (),
                _ => bail!("Unexpected snapshot object {id}"),
            }
        }
        let object = input.read(id)?;
        ensure!(
            output.write(object.kind(), object.data())? == id,
            "Snapshot object mismatch"
        );
    }
    Ok(())
}
