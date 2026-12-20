//! Undo one file at a command or turn boundary and revise the recorded turn end.
use super::{
    Context, Rejection, Restore, Result, Session, Snapshots, Version, ensure, entries, fs, valid,
    valid_id,
};

impl Restore {
    /// Commit hash of the turn that produced this restore action.
    pub fn turn(&self) -> &str {
        &self.turn
    }
    /// Human-readable description of what applying this restore action will do.
    pub fn action(&self) -> &'static str {
        if self.local_only {
            return "Undo only verified edits from this turn; keep other changes";
        }
        match self.status {
            'A' => "Remove added file (keep recovery copy)",
            'D' => "Restore deleted file",
            _ => "Restore previous contents",
        }
    }
    /// Undo this single file change in `s`'s workspace and revise the recorded turn end.
    pub async fn apply(&self, s: &Session) -> Result<Rejection> {
        let repo = Snapshots::new(s)?;
        let _lock = repo.lock().await?;
        let mut list = entries(&repo.session)?;
        let entry = list
            .iter_mut()
            .find(|e| e.commit == self.turn)
            .context("Turn checkpoint no longer available")?;
        let end = entry.end.as_ref().context("No recorded turn end")?;
        valid_id(&entry.commit)?;
        valid_id(end)?;
        valid_id(&self.before)?;
        valid_id(&self.after)?;
        ensure!(valid(&self.path), "Invalid workspace path");
        let baseline = entry.baseline().clone();
        let summary = self.before == baseline;
        if !summary || &self.after != end {
            for (a, b) in [
                (&entry.commit, &self.before),
                (&self.before, &self.after),
                (&self.after, end),
            ] {
                if summary && b != end {
                    continue;
                }
                repo.git(&["merge-base", "--is-ancestor", a, b])
                    .await
                    .context("Command is outside its turn")?;
            }
            if summary {
                // Another file's undo advances the turn end too. Only a change
                // to this path invalidates the displayed summary action.
                repo.bytes(&[
                    "--literal-pathspecs",
                    "diff",
                    "--quiet",
                    "--no-ext-diff",
                    "--no-textconv",
                    &self.after,
                    end,
                    "--",
                    &self.path,
                ])
                .await
                .context("Turn changes have been revised")?;
            }
        }
        if self.local_only {
            ensure!(
                summary && self.status == 'M',
                "Invalid partial undo checkpoint"
            );
            let event = self.apply_local(&repo, entry).await?;
            repo.save(&list)?;
            return Ok(event);
        }
        let mut range = entry.clone();
        range.commit = self.before.clone();
        if let Some(ev) = &mut range.evidence {
            ev.git_base = None;
        }
        range.end = Some(self.after.clone());
        let plan = repo
            .plan(&[range], std::slice::from_ref(&self.path))
            .await?;
        ensure!(!plan.steps.is_empty(), "File already restored");
        ensure!(
            !plan.steps[0].conflict,
            "{} changed in the same places. Nothing was restored.",
            self.path
        );
        let revised = self.revised_end(&repo, end).await?;
        let mut event = Rejection {
            turn: self.turn.clone(),
            path: Some(self.path.clone()),
            command: None,
            remaining: None,
        };
        if !summary {
            let diff = repo
                .diff(&baseline, &revised, Some(&self.turn), &self.path)
                .await?;
            if !diff.text.is_empty() {
                event.command = Some(self.before.clone());
                event.remaining = Some(diff);
            }
        }
        repo.apply(&plan, false).await?;
        entry.end = Some(revised);
        repo.save(&list)?;
        Ok(event)
    }

    // Reverse the same edit against the recorded turn independently of the
    // worktree. A later turn or editor save must not become undoable here.
    async fn revised_end(&self, repo: &Snapshots, end: &str) -> Result<String> {
        let path = self.path.as_str();
        let version = async |id: &str| -> Result<Version> {
            Ok(repo
                .tree(id, &[path])
                .await?
                .remove(path)
                .unwrap_or(Version::Missing))
        };
        let mut before = version(&self.before).await?;
        if self.before != self.turn {
            let recorded = version(end).await?;
            let after = version(&self.after).await?;
            if recorded != after {
                let merged = repo
                    .merged(&recorded, &after, &before)
                    .await?
                    .context("Cannot separate this edit from later changes in the turn")?;
                let Version::Object { mode, .. } = recorded else {
                    anyhow::bail!("Missing file in turn")
                };
                let tmp = tempfile::tempdir()?;
                let file = tmp.path().join("merged");
                fs::write(&file, merged)?;
                let id = repo
                    .git(&[
                        "hash-object",
                        "-w",
                        "--no-filters",
                        "--",
                        file.to_str().context("Invalid temporary path")?,
                    ])
                    .await?;
                before = Version::Object {
                    mode,
                    id: id.trim().into(),
                };
            }
        }
        let object = match &before {
            Version::Object { mode, id } => Some((mode.as_str(), id.as_str())),
            Version::Missing => None,
            Version::Merged(_) => unreachable!(),
        };
        repo.revise(&self.turn, end, path, object).await
    }
}
