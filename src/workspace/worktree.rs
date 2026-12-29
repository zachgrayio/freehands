//! Linked checkout discovery uses libgit2. Git CLI porcelain owns reference,
//! worktree registration and merge transactions. No stash, forced checkout or reset.
use crate::{
    peer::lifecycle::Leases,
    session::{
        self,
        undo::{project_git, resolved},
    },
};
use anyhow::{Context, Result, bail, ensure};
use git2::{Repository, RepositoryState, StatusOptions};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

fn text(p: &Path) -> Result<&str> {
    p.to_str().context("Expected UTF-8 checkout path")
}
pub(crate) fn head(root: &Path) -> Result<String> {
    Ok(Repository::open(root)?
        .head()?
        .peel_to_commit()?
        .id()
        .to_string())
}
pub(crate) fn branch(root: &Path) -> Result<String> {
    let repo = Repository::open(root)?;
    let h = repo.head()?;
    ensure!(h.is_branch(), "Detached HEAD at {}", root.display());
    Ok(h.shorthand().context("Invalid branch name")?.into())
}
pub(crate) fn dirty(root: &Path) -> Result<bool> {
    let repo = Repository::open(root)?;
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .include_ignored(false)
        .recurse_untracked_dirs(true);
    Ok(repo.state() != RepositoryState::Clean || !repo.statuses(Some(&mut opts))?.is_empty())
}

/// Current checkout and its main checkout. Paths are canonical, not Git administrative directories.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Layout {
    /// Root of the current checkout.
    pub current: PathBuf,
    /// Root of the main checkout, irrespective of the checked-out branch name.
    pub main: PathBuf,
}
impl Layout {
    /// Discover ordinary or linked non-bare repositories from any subfolder.
    pub fn discover(cwd: &Path) -> Result<Self> {
        let r = Repository::discover(cwd)?;
        let current = resolved(r.workdir().context("Bare repository")?)?;
        let main = if r.is_worktree() {
            resolved(
                Repository::open(r.commondir())?
                    .workdir()
                    .context("Missing main checkout")?,
            )?
        } else {
            current.clone()
        };
        Ok(Self { current, main })
    }
    /// Match the repository's actual checkout even when the shell used
    /// an alias (notably an 8.3 temporary directory on Windows).
    pub fn at_root(&self, cwd: &Path) -> Result<bool> {
        Ok(resolved(cwd)? == self.current)
    }
    /// Current branch for a checkout, including the main worktree.
    pub fn branch_label(&self) -> String {
        Repository::open(&self.current)
            .ok()
            .and_then(|repo| {
                repo.find_reference("HEAD")
                    .ok()?
                    .symbolic_target()
                    .ok()??
                    .strip_prefix("refs/heads/")
                    .map(String::from)
            })
            .unwrap_or_else(|| "detached".into())
    }
    /// Short branch label for the active linked checkout only.
    pub fn badge(&self) -> Option<String> {
        (self.main != self.current).then(|| self.branch_label())
    }
    /// Names by registered workspace. Do not scan unrelated session directories.
    pub fn branches(&self) -> Result<BTreeMap<PathBuf, String>> {
        let r = Repository::open(&self.main)?;
        let mut map = BTreeMap::new();
        for name in r.worktrees()?.iter().flatten().flatten() {
            let wt = r.find_worktree(name)?;
            if let Ok(path) = resolved(wt.path())
                && path != self.main
                && Repository::open(&path).is_ok_and(|other| {
                    other.is_worktree()
                        && resolved(other.commondir()).ok() == resolved(r.commondir()).ok()
                })
            {
                map.insert(
                    path.clone(),
                    branch(&path).unwrap_or_else(|_| "detached".into()),
                );
            }
        }
        map.insert(
            self.main.clone(),
            branch(&self.main).unwrap_or_else(|_| "detached".into()),
        );
        Ok(map)
    }
    pub(crate) fn target(&self, cwd: &Path, name: Option<&str>) -> Result<PathBuf> {
        let mut target = self.current.clone();
        if let Some(name) = name {
            let path = resolved(&cwd.join(name)).ok();
            let matches = self
                .branches()?
                .into_iter()
                .filter(|(p, b)| b == name || Some(p) == path.as_ref())
                .collect::<Vec<_>>();
            ensure!(
                matches.len() == 1,
                "Expected one registered worktree: {name}"
            );
            target = matches[0].0.clone();
        }
        ensure!(target != self.main, "Cannot use main as a linked worktree");
        Ok(target)
    }
    fn slug(name: &str) -> Result<String> {
        let slug = name.replace(['/', '<', '>', ':', '"', '|', '?', '*', '\\'], "-");
        let first: String = slug.chars().take(48).collect();
        let slug = first.trim_end_matches(['.', ' ']);
        let device = slug
            .split('.')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_uppercase();
        ensure!(
            !slug.is_empty()
                && !matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(1..=9).any(|n| device == format!("COM{n}") || device == format!("LPT{n}")),
            "Reserved worktree name"
        );
        Ok(slug.to_owned())
    }
    fn managed_parent(&self, home: &Path) -> Result<PathBuf> {
        let base = self
            .main
            .file_name()
            .context("Missing repository name")?
            .to_string_lossy();
        let repo: String = base
            .chars()
            .take(32)
            .map(|c| {
                if c.is_ascii_alphanumeric() || ".-_".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let hash = format!("{:x}", Sha256::digest(text(&self.main)?));
        Ok(home
            .join("worktrees")
            .join(format!("{repo}-{}", &hash[..8])))
    }
    fn destination(&self, home: &Path, name: &str) -> Result<PathBuf> {
        let parent = self.managed_parent(home)?;
        fs::create_dir_all(&parent)?;
        let parent = resolved(&parent)?;
        ensure!(
            !parent.starts_with(&self.main) && !parent.starts_with(&self.current),
            "Worktree directory would be nested inside a checkout"
        );
        let slug = Self::slug(name)?;
        for n in 1..=9999 {
            let p = parent.join(if n == 1 {
                slug.clone()
            } else {
                format!("{slug}-{n}")
            });
            if matches!(p.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
                return Ok(p);
            }
        }
        bail!("No available worktree directory")
    }
    /// Validate a new checkout without creating a directory, branch or reservation.
    /// Creation checks again under the lifecycle reservation.
    pub fn validate_start(&self, name: &str, base: Option<&str>) -> Result<String> {
        ensure!(!name.is_empty(), "Enter a branch name");
        ensure!(
            !name.starts_with('-') && name != "HEAD" && git2::Branch::name_is_valid(name)?,
            "Invalid branch name: {name}"
        );
        Self::slug(name)?;
        let repo = Repository::open(&self.current)?;
        match repo.find_branch(name, git2::BranchType::Local) {
            Ok(_) => bail!("Branch already exists: {name}"),
            Err(e) if e.code() == git2::ErrorCode::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let base = base.unwrap_or("HEAD");
        Ok(repo
            .revparse_single(base)
            .and_then(|o| o.peel_to_commit())
            .with_context(|| format!("Invalid base revision: {base}"))?
            .id()
            .to_string())
    }
    pub(crate) async fn create(
        &self,
        home: &Path,
        name: &str,
        base: Option<&str>,
    ) -> Result<(Checkout, Leases)> {
        let commit = self.validate_start(name, base)?;
        let path = self.destination(home, name)?;
        // Reserve the empty directory before Git creates a checkout or
        // branch. On contention remove only the still-empty directory.
        fs::create_dir(&path)?;
        let target = match Leases::acquire(home, &[&path]).await {
            Ok(lease) => lease,
            Err(e) => {
                let _ = fs::remove_dir(&path);
                return Err(e.context("Reserving worktree destination"));
            }
        };
        let setup = async {
            target.exclusive(&path, None).await?;
            let args = ["worktree", "add", "-b", name, "--", text(&path)?, &commit];
            target.track(project_git(&self.current, &args)).await
        }
        .await;
        if let Err(e) = setup {
            let _ = fs::remove_dir(&path);
            target.release(&[], "").await?;
            return Err(e);
        }
        Ok((
            Checkout {
                root: path,
                branch: name.into(),
                tip: commit,
                installed: BTreeMap::new(),
            },
            target,
        ))
    }
}

/// Create a managed linked checkout and inherit the current repository's trust decision.
pub async fn add(
    home: &Path,
    cwd: &Path,
    name: Option<&str>,
    base: Option<&str>,
) -> Result<PathBuf> {
    let layout = Layout::discover(cwd)?;
    let auto = format!("freehands/{}", &Uuid::new_v4().to_string()[..8]);
    let trust = super::trust(home, cwd)?;
    let leases = Leases::acquire(home, &[&layout.current]).await?;
    let result = leases
        .track(async {
            let (mut checkout, target) = layout.create(home, name.unwrap_or(&auto), base).await?;
            let path = checkout.root.clone();
            let setup = async {
                target.exclusive(&path, None).await?;
                checkout.includes(&layout.current).await?;
                if let Some(value) = trust {
                    super::set_trust(home, &path, value)?;
                }
                Ok(())
            }
            .await;
            let outcome = checkout.resolve(home, &layout.main, &target, setup).await;
            target.release(&[], "").await?;
            outcome?;
            Ok(path)
        })
        .await;
    leases.release(&[], "").await?;
    result
}

pub(crate) fn active(home: &Path, root: &Path) -> Result<Vec<String>> {
    session::active_under(home, root)
}
/// List current Git branches, checkout status and open session IDs.
pub fn list(home: &Path, cwd: &Path) -> Result<String> {
    let mut out = vec![];
    let branches = Layout::discover(cwd)?.branches()?;
    // One newest-first inventory for display only. Destructive operations
    // still call active() under the checkout lease with fresh metadata.
    let sessions = session::inventory(home, None)?;
    // One canonicalization per distinct cwd, including aliases and missing
    // directories. Never cache a lock result for a destructive operation.
    let mut roots = BTreeMap::new();
    for (path, name) in branches {
        let mut ids = vec![];
        let mut recent = vec![];
        for m in &sessions {
            if m.active_under(home, &path, || {
                roots
                    .entry(&m.cwd)
                    .or_insert_with(|| resolved(&m.cwd).ok())
                    .as_ref()
                    .is_some_and(|p| p.starts_with(&path))
            }) {
                ids.push(m.id.as_str());
            } else if recent.len() < 3 && m.cwd == path && (m.calls > 0 || !m.title.is_empty()) {
                recent.push(&m.id[..8]);
            }
        }
        let suffix = if recent.is_empty() {
            String::new()
        } else {
            format!(" · recent {}", recent.join(" "))
        };
        out.push(format!(
            "[{name}] {} · {} · {} active {}{suffix}",
            path.display(),
            if dirty(&path)? { "dirty" } else { "clean" },
            ids.len(),
            ids.join(" ")
        ));
    }
    Ok(out.join("\n"))
}

pub(crate) async fn merge(main: &Path, linked: &Path) -> Result<String> {
    let source = branch(linked)?;
    let dest = branch(main)?;
    ensure!(source != dest, "Both checkouts are on the same branch");
    ensure!(!dirty(linked)?, "Commit worktree changes first");
    ensure!(!dirty(main)?, "Main worktree has uncommitted changes");
    let commit = head(linked)?;
    if let Err(e) = project_git(
        main,
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            "--no-overwrite-ignore",
            "--no-autostash",
            &commit,
        ],
    )
    .await
    {
        if Repository::open(main)?.state() == RepositoryState::Merge {
            project_git(main, &["merge", "--abort"])
                .await
                .context("Merge failed. Automatic abort failed; review main before continuing")?;
        }
        return Err(e);
    }
    Ok(format!("Merged {source} into {dest}"))
}

pub(crate) async fn remove(home: &Path, main: &Path, linked: &Path, delete: bool) -> Result<()> {
    ensure!(!dirty(linked)?, "Commit worktree changes first");
    let name = delete.then(|| branch(linked)).transpose()?;
    project_git(main, &["worktree", "remove", "--", text(linked)?]).await?;
    ensure!(
        !linked.try_exists()?,
        "Git left files at {}. Check for open files before cleaning up. The branch was kept.",
        linked.display()
    );
    // Clear only this checkout's decision, before releasing the reservation.
    let key = text(linked)?;
    if crate::config(home)?["projects"].get(key).is_some() {
        crate::configure(home, |v| {
            if let Some(projects) = v["projects"].as_object_mut() {
                projects.remove(key);
            }
        })
        .context("Worktree removed, but could not clear its trust decision")?;
    }
    if let Some(name) = name {
        project_git(main, &["branch", "-d", "--", &name])
            .await
            .context("Worktree removed; Git refused safe branch deletion")?;
    }
    Ok(())
}

mod cleanup;
pub use cleanup::Cleanup;

/// Merge and/or remove one linked checkout under lifecycle reservations.
pub async fn manage(
    home: &Path,
    cwd: &Path,
    target: Option<&str>,
    integrate: bool,
    delete_checkout: bool,
    delete_branch: bool,
) -> Result<String> {
    let layout = Layout::discover(cwd)?;
    let linked = layout.target(cwd, target)?;
    ensure!(
        !delete_checkout || linked != layout.current,
        "Cannot remove current worktree; run from main or use /worktree finish"
    );
    manage_target(
        home,
        &layout,
        linked,
        integrate,
        delete_checkout,
        delete_branch,
        None,
    )
    .await
}

async fn manage_target(
    home: &Path,
    layout: &Layout,
    linked: PathBuf,
    integrate: bool,
    delete_checkout: bool,
    delete_branch: bool,
    expected: Option<&Cleanup>,
) -> Result<String> {
    let main = &layout.main;
    let mut roots = vec![linked.as_path()];
    if integrate {
        roots.push(main);
    }
    let leases = Leases::acquire(home, &roots).await?;
    let mut changed = vec![];
    let mut notice = String::new();
    let result = leases
        .track(async {
            ensure!(
                layout.branches()?.contains_key(&linked),
                "Worktree registration changed"
            );
            if delete_checkout {
                leases.exclusive(&linked, None).await?;
                ensure!(
                    active(home, &linked)?.is_empty(),
                    "Worktree in use by Freehands"
                );
            }
            let mut report = String::new();
            if integrate {
                report = merge(main, &linked).await?;
                changed.push(main.as_path());
                notice = format!("{report}: {}", head(main)?);
            }
            if delete_checkout {
                if let Some(expected) = expected {
                    ensure!(
                        Cleanup::inspect(home, &linked)?.as_ref() == Some(expected),
                        "Worktree, comparison branch or saved sessions changed; kept worktree"
                    );
                }
                remove(home, main, &linked, delete_branch)
                    .await
                    .with_context(|| {
                        format!(
                            "{report} Could not complete removal of {}",
                            linked.display()
                        )
                    })?;
                report += &format!(" Removed {}", linked.display());
            }
            Ok(report)
        })
        .await;
    leases.release(&changed, &notice).await?;
    result
}

/// Selection of pre-session edits for a new checkout. No policy permits cleanup of peer edits.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Policy {
    /// Move verified edits only. Require confirmation for pre-session changes.
    #[default]
    Auto,
    /// Transfer solo WIP, preserving staged files in the source.
    MoveAll,
    /// Copy eligible changes and leave originals untouched.
    Keep,
    /// Leave all edits in place and start from a committed revision.
    Clean,
}

/// Keep a rollback inventory, not just the name of a branch we once created.
/// A hook or an editor can change either the ref or the checkout before handoff.
pub(crate) struct Checkout {
    pub root: PathBuf,
    branch: String,
    tip: String,
    installed: BTreeMap<String, Option<git2::Oid>>,
}
impl Checkout {
    pub fn record(&mut self, path: &str, id: Option<git2::Oid>) {
        self.installed.insert(path.into(), id);
    }
    pub async fn includes(&mut self, from: &Path) -> Result<()> {
        let to = &self.root;
        use ignore::gitignore::GitignoreBuilder;
        use std::io::Read;
        let file = from.join(".worktreeinclude");
        match file.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            m => ensure!(m?.is_file(), "Expected a regular .worktreeinclude file"),
        }
        let mut builder = GitignoreBuilder::new(from);
        for line in fs::read_to_string(&file)?.lines() {
            ensure!(
                !line.contains([char::from(92), ':']) && !line.split('/').any(|p| p == ".."),
                "Unsafe .worktreeinclude pattern"
            );
            builder.add_line(None, line)?;
        }
        let matcher = builder.build()?;
        let data = project_git(
            from,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ],
        )
        .await?;
        for p in std::str::from_utf8(&data)?.split_terminator('\0') {
            if !matcher.matched_path_or_any_parents(p, false).is_ignore() {
                continue;
            }
            let src = from.join(p);
            let dest = to.join(p);
            ensure!(
                src.symlink_metadata()?.is_file() && resolved(&src)? == src,
                "Unsafe included file {p}"
            );
            let mut parent = to.to_owned();
            for component in p.split('/') {
                ensure!(
                    !component.is_empty()
                        && !matches!(component, "." | "..")
                        && !component.eq_ignore_ascii_case(".git")
                        && !component.contains([char::from(92), ':']),
                    "Unsafe include path"
                );
                parent.push(component);
                if parent == dest {
                    break;
                }
                if !parent.try_exists()? {
                    fs::create_dir(&parent)?;
                }
                ensure!(
                    parent.symlink_metadata()?.is_dir() && resolved(&parent)? == parent,
                    "Unsafe include directory"
                );
            }
            let mut tmp = tempfile::NamedTempFile::new_in(
                dest.parent().context("Invalid include destination")?,
            )?;
            let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                let mut bytes = Vec::new();
                fs::File::open(src)?
                    .take((32 << 20) + 1)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= 32 << 20, "Worktree include exceeds 32 MiB");
                Ok(bytes)
            })
            .await??;
            use std::io::Write;
            tmp.write_all(&bytes)?;
            tmp.persist_noclobber(&dest)?;
            self.installed.insert(
                p.into(),
                Some(git2::Oid::hash_object(git2::ObjectType::Blob, &bytes)?),
            );
        }
        Ok(())
    }

    pub async fn resolve<T>(
        &self,
        home: &Path,
        main: &Path,
        lease: &Leases,
        result: Result<T>,
    ) -> Result<T> {
        if let Err(e) = result {
            let rollback = async {
                lease.exclusive(&self.root, None).await?;
                ensure!(active(home, &self.root)?.is_empty(), "Worktree in use");
                lease.track(self.rollback(home, main)).await
            }
            .await;
            if let Err(clean) = rollback {
                return Err(e.context(format!(
                    "Source unchanged; kept {}: {clean}",
                    self.root.display()
                )));
            }
            return Err(e);
        }
        result
    }

    fn verify(&self) -> Result<Vec<String>> {
        ensure!(
            branch(&self.root)? == self.branch && head(&self.root)? == self.tip,
            "Checkout changed"
        );
        let repo = Repository::open(&self.root)?;
        let tree = repo.head()?.peel_to_tree()?;
        let mut added = vec![];
        let mut opts = StatusOptions::new();
        opts.include_untracked(true)
            .include_ignored(true)
            .recurse_untracked_dirs(true)
            .recurse_ignored_dirs(true);
        for entry in repo.statuses(Some(&mut opts))?.iter() {
            let p = entry.path().context("Non UTF-8 path in new checkout")?;
            ensure!(self.installed.contains_key(p), "Unexpected changes at {p}");
        }
        for (p, id) in &self.installed {
            let path = self.root.join(p);
            ensure!(
                resolved(path.parent().context("No parent")?)?
                    == path.parent().context("No parent")?,
                "Changed directory at {p}"
            );
            match id {
                Some(expected) => {
                    let meta = path.symlink_metadata()?;
                    let actual = if meta.is_symlink() {
                        git2::Oid::hash_object(
                            git2::ObjectType::Blob,
                            fs::read_link(&path)?.as_os_str().as_encoded_bytes(),
                        )?
                    } else {
                        ensure!(meta.is_file(), "Unexpected file type at {p}");
                        git2::Oid::hash_file(git2::ObjectType::Blob, &path)?
                    };
                    ensure!(actual == *expected, "New checkout changed at {p}");
                    match tree.get_path(Path::new(p)) {
                        Err(e) if e.code() == git2::ErrorCode::NotFound => added.push(p.clone()),
                        Err(e) => return Err(e.into()),
                        Ok(_) => (),
                    }
                }
                None => ensure!(
                    matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
                    "New checkout changed at {p}"
                ),
            }
        }
        ensure!(repo.index()?.write_tree()? == tree.id(), "Index changed");
        Ok(added)
    }
    async fn rollback(&self, home: &Path, main: &Path) -> Result<()> {
        let added = self.verify()?;
        let mut restore = vec![];
        for p in self.installed.keys() {
            if added.contains(p) {
                fs::remove_file(self.root.join(p))?;
            } else {
                restore.push(p.as_str());
            }
        }
        for chunk in restore.chunks(100) {
            let mut args = vec!["--literal-pathspecs", "restore", "--worktree", "--"];
            args.extend_from_slice(chunk);
            project_git(&self.root, &args).await?;
        }
        // Never force removal: Git rechecks for remaining unrelated edits.
        remove(home, main, &self.root, false).await?;
        project_git(
            main,
            &[
                "update-ref",
                "-d",
                &format!("refs/heads/{}", self.branch),
                &self.tip,
            ],
        )
        .await?;
        Ok(())
    }
}
