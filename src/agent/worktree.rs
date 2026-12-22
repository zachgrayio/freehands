//! Idle-session worktree transactions. Session metadata is the commit point:
//! before publication only the new checkout may change; after publication
//! never roll the session back because cleanup or peer notification failed.
use super::Agent;
use crate::{
    peer::lifecycle::Leases,
    session::undo::{Snapshots, resolved},
    workspace::{
        self,
        worktree::{self, Layout, Policy},
    },
};
use anyhow::{Context, Result, ensure};
use std::path::Path;

impl Agent {
    async fn handoff(
        &mut self,
        from: &Snapshots,
        target: &Path,
        returning_from: Option<&str>,
    ) -> Result<Snapshots> {
        self.runner.notebook.reset().await?;
        let old = self.session.meta.clone();
        // After removal discovery can no longer derive an empty chat's title
        // from its linked branch. Preserve that label at the commit point.
        if let Some(branch) = returning_from
            && old.title.is_empty()
            && old.calls == 0
            && !self.session.dir.join("journal.jsonl").exists()
        {
            self.session.meta.title = branch.to_owned();
        }
        self.session.meta.cwd = target.into();
        let result = async {
            let new = from.seed(&self.session).await?;
            from.preserve_evidence()?;
            self.session.save().await?;
            Ok(new)
        }
        .await;
        if result.is_err() {
            self.session.meta = old;
        }
        result
    }
    async fn rejoin(&mut self, report: &mut String) -> Result<()> {
        self.notes.push(format!(
            "[harness] {report}. Undo history follows this session. Run commands relative to {}.",
            self.session.meta.cwd.display()
        ));
        if let Some(p) = self.peer.take()
            && let Err(e) = p.depart(&self.session.meta.cwd).await
        {
            report.push_str(&format!("; old peer departure failed: {e}"));
        }
        self.join_workspace().await.with_context(|| {
            format!("{report}; destination peering failed. Reopen this session before editing")
        })
    }
    /// Move this session and its attributed edits to a newly created checkout.
    pub async fn move_worktree(
        &mut self,
        name: Option<&str>,
        base: Option<&str>,
        policy: Policy,
        trusted: bool,
    ) -> Result<String> {
        let layout = Layout::discover(&self.session.meta.cwd)?;
        let root = &layout.current;
        ensure!(
            resolved(&self.session.meta.cwd)? == *root,
            "Start at the repository root to migrate session-relative Undo paths"
        );
        let auto = format!("freehands/{}", &self.session.meta.id[..8]);
        let name = name.unwrap_or(&auto);
        let home = self.settings.home.clone();
        let from = Snapshots::new(&self.session)?;
        let leases = Leases::acquire(&home, &[root]).await?;
        let mut changed = vec![];
        let result = leases.track(async {
            let peers = leases.other_sessions(root, &self.session.meta.id).await?;
            let head = worktree::head(root)?;
            let plan = from.transfer(head.clone(), policy, peers).await?;
            let (mut checkout,target) = layout
                .create(&home, name, Some(base.unwrap_or(&head)))
                .await?;
            let dest = checkout.root.clone();
            let staged = async {
                target.exclusive(&dest, None).await?;
                ensure!(!worktree::dirty(&dest)?, "New worktree is not clean");
                checkout.includes(root).await?;
                let original = std::mem::replace(&mut self.session.meta.cwd, dest.clone());
                let to = Snapshots::new(&self.session);
                self.session.meta.cwd = original;
                plan.write(&from, &to?, &mut checkout)?;
                self.handoff(&from, &dest, None).await
            }
            .await;
            let to = match checkout.resolve(&home, &layout.main, &target, staged).await {
                Ok(to) => to,
                Err(e) => {
                    target.release(&[], "").await?;
                    return Err(e);
                }
            };
            let mut report = format!(
                "Moved workspace to Git worktree {} (branch {name}, from {}); copied {} path(s)",
                dest.display(),
                root.display(),
                plan.copy.len()
            );
            if let Err(e) = workspace::set_trust(&home, &dest, trusted) {
                report.push_str(&format!("; could not save project trust: {e}"));
            }
            if !plan.skipped.is_empty() {
                report.push_str(&format!(
                    "; review paths preserved in source: {}",
                    plan.skipped.join(", ")
                ));
            }
            if !plan.clean.is_empty() {
                changed.push(root.as_path());
            }
            if let Err(e) = plan.cleanup(&from, &to).await {
                report.push_str(&format!("; source cleanup incomplete: {e:#}"));
            }
            let release = target.release(&[], "").await;
            self.rejoin(&mut report).await?;
            release?;
            Ok(report)
        })
        .await;
        leases
            .release(&changed, &format!("Moved to worktree {name}"))
            .await?;
        result
    }
    /// Merge, return this session to main, then remove the unpinned checkout.
    pub async fn finish_worktree(&mut self, delete: bool) -> Result<String> {
        let layout = Layout::discover(&self.session.meta.cwd)?;
        let old = &layout.current;
        let main = &layout.main;
        ensure!(
            old != main && resolved(&self.session.meta.cwd)? == *old,
            "Run finish from the linked worktree root"
        );
        let home = self.settings.home.clone();
        let from = Snapshots::new(&self.session)?;
        let leases = Leases::acquire(&home, &[main, old]).await?;
        let mut changed = vec![];
        let mut notice = String::new();
        let result = leases.track(async {
            leases.exclusive(old, Some(&self.session.meta.id)).await?;
            ensure!(
                worktree::active(&home, old)?.iter().all(|s| *s == self.session.meta.id),
                "Worktree in use by Freehands"
            );
            let branch = worktree::branch(old)?;
            let mut report = worktree::merge(main, old).await?;
            changed.push(main.as_path());
            notice = format!("{report}: {}", worktree::head(main)?);
            self.handoff(&from, main, Some(&branch)).await.with_context(|| {
                format!("{report}, but session remains at {}", old.display())
            })?;
            report.push_str(&format!(" and moved session back to {}", main.display()));
            if let Some(p)=self.peer.take() && let Err(e)=p.depart(main).await {
                report.push_str(&format!("; old peer departure failed: {e}"));
            }
            let removal = async {
                leases.exclusive(old, None).await?;
                ensure!(worktree::active(&home, old)?.is_empty(), "Worktree in use");
                worktree::remove(&home, main, old, delete).await
            }.await;
            if let Err(e) = removal {
                if old.exists() {
                    report.push_str(&format!(
                        "; could not remove {}: {e:#}. Run /worktree rm {branch} after closing handles.",
                        old.display()
                    ));
                } else {
                    report.push_str(&format!("; {e:#}"));
                }
            }
            Ok(report)
        }).await;
        let released = leases.release(&changed, &notice).await;
        let mut report = result?;
        self.rejoin(&mut report).await?;
        if let Some(p) = &self.peer
            && let Err(e) = p.announce_merge(&notice).await
        {
            report.push_str(&format!("; merge notification failed: {e}"));
        }
        released?;
        Ok(report)
    }
}
#[cfg(test)]
mod tests;
