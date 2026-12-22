//! Workspace menu deletions are scoped to the path and sessions reviewed
//! in the dialog. A confirmation never authorizes a fresh path lookup alone.
use super::worktree::Layout;
use crate::{
    peer::lifecycle::Leases,
    session::{self, TrashBatch, undo::resolved},
};
use anyhow::{Context, Result, ensure};
use same_file::Handle;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Rows = BTreeMap<String, PathBuf>;

/// Snapshot for a single workspace confirmation. Session-only actions also
/// work for a saved path whose checkout has already been removed.
pub struct Deletion {
    home: PathBuf,
    root: PathBuf,
    folder: Option<Folder>,
    rows: Rows,
}

#[derive(PartialEq, Eq)]
struct Folder {
    identity: Handle,
    linked: Option<PathBuf>,
}

impl Folder {
    fn inspect(home: &Path, launch: &Path, root: &Path) -> Result<Self> {
        ensure!(
            root.file_name().is_some()
                && root.symlink_metadata()?.is_dir()
                && resolved(root)? == root,
            "Choose a real folder, not a root, link or redirected path"
        );
        ensure!(
            root.to_str()
                .is_some_and(|s| !s.chars().any(char::is_control)),
            "Cannot safely display this path for confirmation"
        );
        let home = resolved(home)?;
        let worktrees = home.join("worktrees");
        ensure!(
            !home.starts_with(root)
                && (!root.starts_with(&home)
                    || root.parent().and_then(Path::parent) == Some(worktrees.as_path())),
            "Cannot delete Freehands data folders"
        );
        ensure!(
            !resolved(launch)?.starts_with(root),
            "Launch Freehands outside this folder before deleting it"
        );
        if let Some(user) = std::env::home_dir() {
            ensure!(
                !resolved(&user)?.starts_with(root),
                "Cannot delete your home directory or its parents"
            );
        }
        ensure!(
            !root
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case(".git")),
            "Cannot delete Git administrative directories"
        );
        let mut linked = None;
        if root.join(".git").try_exists()? {
            let layout = Layout::discover(root).context("Cannot verify the Git checkout")?;
            ensure!(layout.current == root, "Git checkout changed");
            if layout.main != root {
                ensure!(
                    layout.branches()?.contains_key(root),
                    "Worktree is not registered"
                );
                ensure!(
                    !super::worktree::dirty(root)?,
                    "Commit or move worktree changes before removing it"
                );
                linked = Some(layout.main);
            } else {
                ensure!(
                    git2::Repository::open(root)?.worktrees()?.is_empty(),
                    "Remove linked worktrees before deleting the main checkout"
                );
            }
        }
        Ok(Self {
            identity: Handle::from_path(root)?,
            linked,
        })
    }
}

impl Deletion {
    /// Capture all matching histories, including running sessions not yet saved.
    pub fn inspect<'a>(
        home: &Path,
        launch: &Path,
        root: PathBuf,
        delete_folder: bool,
        running: impl IntoIterator<Item = (&'a str, &'a Path)>,
    ) -> Result<Self> {
        ensure!(root.is_absolute(), "Expected an absolute workspace path");
        let folder = delete_folder
            .then(|| Folder::inspect(home, launch, &root))
            .transpose()?;
        let mut plan = Self {
            home: home.to_owned(),
            root,
            folder,
            rows: Rows::new(),
        };
        plan.rows = plan.saved()?;
        for (id, path) in running {
            if plan.includes(path) {
                plan.rows.insert(id.into(), path.into());
            }
        }
        ensure!(
            delete_folder || !plan.rows.is_empty(),
            "No sessions in this folder"
        );
        Ok(plan)
    }

    /// Match an exact sidebar group, or every descendant for folder removal.
    pub fn includes(&self, path: &Path) -> bool {
        if self.folder.is_some() {
            path.starts_with(&self.root)
        } else {
            path == self.root
        }
    }
    /// Check a live worker against the identities in the confirmation.
    pub fn contains(&self, id: &str) -> bool {
        self.rows.contains_key(id)
    }
    fn saved(&self) -> Result<Rows> {
        Ok(session::inventory(&self.home, None)?
            .into_iter()
            .filter(|m| self.includes(&m.cwd))
            .map(|m| (m.id, m.cwd))
            .collect())
    }
    /// This text deliberately shows the full path rather than the sidebar's abbreviation.
    pub fn summary(&self) -> String {
        let path = self.root.display();
        let count = self.rows.len();
        let sessions = if count == 1 {
            "1 session".to_owned()
        } else {
            format!("{count} sessions")
        };
        if let Some(folder) = &self.folder {
            let files = if folder.linked.is_some() {
                "Permanently remove the checkout and ignored files. Git keeps the branch and commits."
            } else {
                "Permanently delete all files and subfolders, including ignored files, uncommitted changes and any local Git history."
            };
            format!(
                "{path}\n\n{files} This cannot be undone. Freehands clears trust for this folder and its subfolders and moves {sessions} to session trash."
            )
        } else {
            format!(
                "{path}\n\nEnd and move {sessions} in this folder to session trash, including hidden sessions? Files, trust and sessions in subfolders will be kept."
            )
        }
    }
    /// Recheck every ID and lock it before touching either the files or history.
    pub async fn execute(self, launch: &Path) -> Result<()> {
        if self.folder.is_none() {
            return self.claim()?.commit(&self.home);
        }
        let leases = Leases::acquire(&self.home, &[&self.root]).await?;
        let result = leases
            .track(async {
                leases.exclusive(&self.root, None).await?;
                ensure!(
                    session::active_under(&self.home, &self.root)?.is_empty(),
                    "End sessions in other windows first"
                );
                let batch = self.claim()?;
                let current = Folder::inspect(&self.home, launch, &self.root)?;
                ensure!(
                    self.folder.as_ref() == Some(&current),
                    "Folder changed; confirm again"
                );
                let root = &self.root;
                let home = &self.home;
                // Close the identity handles before asking Windows to remove the directory.
                drop(current.identity);
                drop(self.folder);
                if let Some(main) = current.linked {
                    super::worktree::remove(home, &main, root, false).await?;
                } else {
                    let target = root.clone();
                    tokio::task::spawn_blocking(move || fs::remove_dir_all(target)).await??;
                }
                ensure!(
                    !root.try_exists()?,
                    "Folder still exists; histories were kept"
                );
                crate::configure(home, |data| {
                    if let Some(projects) = data["projects"].as_object_mut() {
                        projects.retain(|path, _| !Path::new(path).starts_with(root));
                    }
                })
                .context("Folder deleted but could not clear trust")?;
                batch
                    .commit(home)
                    .context("Folder deleted but could not trash all sessions")
            })
            .await;
        leases.release(&[], "").await?;
        result
    }
    fn claim(&self) -> Result<TrashBatch> {
        let saved = self.saved()?;
        ensure!(
            saved
                .iter()
                .all(|(id, path)| self.rows.get(id) == Some(path)),
            "Sessions changed; confirm again"
        );
        TrashBatch::claim(&self.home, &saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Mode, Session};

    async fn save(home: &Path, cwd: &Path) -> Result<Session> {
        let mut session = Session::open(home, cwd, Mode::Local, "m".into(), "low".into(), None)?;
        session.save().await?;
        Ok(session)
    }

    fn plan(home: &Path, path: &Path, folder: bool) -> Result<Deletion> {
        Deletion::inspect(home, home, path.to_owned(), folder, [])
    }

    #[tokio::test]
    async fn sessions_only_uses_every_exact_match_and_leaves_trust_and_children() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("home");
        let path = tmp.path().join("repo");
        let child = path.join("nested");
        fs::create_dir_all(&child)?;
        fs::create_dir(&home)?;
        fs::write(path.join("file"), "keep")?;
        super::super::set_trust(&home, &path, true)?;
        for _ in 0..8 {
            drop(save(&home, &path).await?);
        }
        drop(save(&home, &child).await?);
        let preview = plan(&home, &path, false)?;
        assert_eq!(preview.rows.len(), 8);
        preview.execute(&home).await?;
        assert_eq!(session::list(&home, &path)?.len(), 0);
        assert_eq!(session::list(&home, &child)?.len(), 1);
        assert_eq!(super::super::trust(&home, &path)?, Some(true));
        assert_eq!(fs::read_to_string(path.join("file"))?, "keep");
        assert_eq!(fs::read_dir(home.join("trash"))?.count(), 8);
        Ok(())
    }

    #[tokio::test]
    async fn folder_removes_descendant_sessions_and_trust_but_not_neighbor() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = resolved(tmp.path())?;
        let home = base.join("data");
        let path = base.join("project");
        let child = path.join("child");
        let other = base.join("project-two");
        fs::create_dir(&home)?;
        for folder in [&path, &child, &other] {
            fs::create_dir_all(folder)?;
            super::super::set_trust(&home, folder, true)?;
            drop(save(&home, folder).await?);
            fs::write(folder.join("file"), "contents")?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, path.join("link"))?;
        #[cfg(windows)]
        ensure!(
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(path.join("link"))
                .arg(&other)
                .output()?
                .status
                .success()
        );
        let preview = plan(&home, &path, true)?;
        assert!(preview.summary().contains(&path.display().to_string()));
        preview.execute(&home).await?;
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(other.join("file"))?, "contents");
        assert_eq!(
            crate::config(&home)?["projects"]
                .as_object()
                .expect("projects")
                .len(),
            1
        );
        assert_eq!(super::super::trust(&home, &other)?, Some(true));
        assert_eq!(session::all(&home)?.len(), 1);
        assert_eq!(session::list(&home, &other)?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn stale_membership_or_locked_sessions_abort_the_whole_batch() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = resolved(tmp.path())?;
        let home = base.join("data");
        let path = base.join("repo");
        fs::create_dir(&home)?;
        fs::create_dir(&path)?;
        drop(save(&home, &path).await?);
        let stale = plan(&home, &path, true)?;
        let busy = save(&home, &path).await?;
        assert!(plan(&home, &path, false)?.execute(&home).await.is_err());
        assert!(plan(&home, &path, true)?.execute(&home).await.is_err());
        drop(busy);
        assert!(stale.execute(&home).await.is_err());
        assert_eq!(session::list(&home, &path)?.len(), 2);
        assert!(path.is_dir());
        Ok(())
    }

    #[tokio::test]
    async fn protect_launch_data_and_replacement_folders() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = resolved(tmp.path())?;
        let home = base.join("data");
        let path = base.join("repo");
        fs::create_dir(&home)?;
        fs::create_dir(&path)?;
        assert!(plan(&home, &home, true).is_err());
        assert!(plan(&home, &base, true).is_err());
        assert!(Deletion::inspect(&home, &path, path.clone(), true, []).is_err());
        let review = plan(&home, &path, true)?;
        fs::rename(&path, base.join("old"))?;
        fs::create_dir(&path)?;
        assert!(review.execute(&home).await.is_err());
        assert!(path.is_dir());
        Ok(())
    }

    #[tokio::test]
    async fn linked_checkout_keeps_branch_and_refuses_dirty_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = resolved(tmp.path())?;
        let main = home.join("repo");
        let repo = git2::Repository::init(&main)?;
        let sig = git2::Signature::now("test", "test@example.org")?;
        let tree = repo.find_tree(repo.index()?.write_tree()?)?;
        repo.commit(Some("HEAD"), &sig, &sig, "fixture", &tree, &[])?;
        super::super::set_trust(&home, &main, true)?;
        let wt = super::super::worktree::add(&home, &main, Some("remove-test"), None).await?;
        drop(save(&home, &wt).await?);
        let preview = plan(&home, &wt, true)?;
        fs::write(wt.join("dirty"), "keep")?;
        assert!(preview.execute(&home).await.is_err());
        assert!(wt.join("dirty").exists());
        assert_eq!(session::list(&home, &wt)?.len(), 1);
        fs::remove_file(wt.join("dirty"))?;
        plan(&home, &wt, true)?.execute(&home).await?;
        assert!(!wt.exists());
        assert!(
            repo.find_branch("remove-test", git2::BranchType::Local)
                .is_ok()
        );
        assert!(session::all(&home)?.is_empty());
        Ok(())
    }
}
