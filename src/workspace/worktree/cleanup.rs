//! Last-session cleanup is opt-in and never deletes a branch.
use super::{Layout, branch, dirty, manage_target, resolved, session};
use anyhow::{Result, ensure};
use git2::{ErrorCode, Repository};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
struct Comparison {
    base: String,
    tip: git2::Oid,
    base_tip: git2::Oid,
    ahead: usize,
}

impl Layout {
    /// Check the repository-specific location without computing a Git diff.
    /// Destructive actions must still validate registration and session state.
    pub fn is_managed(&self, home: &Path) -> Result<bool> {
        Ok(self.current != self.main
            && self.current.parent() == Some(self.managed_parent(&resolved(home)?)?.as_path()))
    }

    fn comparison(&self) -> Result<Comparison> {
        let repo = Repository::open(&self.main)?;
        let (base, base_tip) = match repo.find_reference("refs/heads/main") {
            Ok(r) => ("main".to_owned(), r.peel_to_commit()?.id()),
            Err(e) if e.code() == ErrorCode::NotFound => {
                (branch(&self.main)?, repo.head()?.peel_to_commit()?.id())
            }
            Err(e) => return Err(e.into()),
        };
        let tip = Repository::open(&self.current)?
            .head()?
            .peel_to_commit()?
            .id();
        let (ahead, _) = repo.graph_ahead_behind(tip, base_tip)?;
        Ok(Comparison {
            base,
            tip,
            base_tip,
            ahead,
        })
    }

    /// Count commits absent from local main, falling back to the primary checkout's branch.
    pub fn commits_outside_main(&self) -> Result<(usize, String)> {
        let c = self.comparison()?;
        Ok((c.ahead, c.base))
    }
}

/// Immutable preview. Revalidate the same checkout and both tips under the
/// normal `/worktree rm` reservation, not just when opening the dialog.
#[derive(Debug, PartialEq, Eq)]
pub struct Cleanup {
    root: PathBuf,
    main: PathBuf,
    branch: String,
    comparison: Comparison,
    dirty: bool,
}

impl Cleanup {
    /// Only registered linked checkouts in this repository's Freehands namespace
    /// qualify. Include nested sessions, even if they have no messages yet.
    pub fn inspect(home: &Path, cwd: &Path) -> Result<Option<Self>> {
        let Ok(layout) = Layout::discover(cwd) else {
            return Ok(None);
        };
        let root = &layout.current;
        if !layout.is_managed(home)? {
            return Ok(None);
        }
        let Ok(name) = branch(root) else {
            return Ok(None);
        };
        // The checkout stays registered in our repository-specific directory
        // even when Git switches or renames its branch after creation.
        if layout.branches()?.get(root) != Some(&name)
            || session::inventory(home, None)?.iter().any(|m| {
                m.cwd.starts_with(root) || resolved(&m.cwd).is_ok_and(|p| p.starts_with(root))
            })
        {
            return Ok(None);
        }
        let comparison = layout.comparison()?;
        Ok(Some(Self {
            branch: name,
            comparison,
            dirty: dirty(root)?,
            root: layout.current,
            main: layout.main,
        }))
    }

    /// Checkout shown for confirmation.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Do not offer destructive actions for dirty checkouts.
    pub fn can_remove(&self) -> bool {
        !self.dirty
    }

    /// Explain reachability rather than assuming that an unpushed branch was merged.
    pub fn summary(&self) -> String {
        let base = &self.comparison.base;
        let commits = match self.comparison.ahead {
            0 => format!("All commits on “{}” are in “{}”.", self.branch, base),
            n => format!(
                "“{}” has {n} commit{} not in “{}”.",
                self.branch,
                if n == 1 { "" } else { "s" },
                base
            ),
        };
        let action = if self.dirty {
            "Uncommitted or untracked changes found. The worktree will be kept."
        } else {
            "Removal deletes the checkout, including ignored files. The local branch and its commits are kept."
        };
        format!(
            "No saved sessions remain in {}. {commits} {action}",
            self.root.display()
        )
    }

    /// Remove only the confirmed checkout; never merge or delete its branch.
    pub async fn remove(self, home: &Path) -> Result<()> {
        ensure!(self.can_remove(), "Worktree has uncommitted changes");
        let layout = Layout::discover(&self.main)?;
        ensure!(
            layout.main == self.main && layout.current == self.main,
            "Main checkout changed"
        );
        manage_target(
            home,
            &layout,
            self.root.clone(),
            false,
            true,
            false,
            Some(&self),
        )
        .await?;
        Ok(())
    }
}
