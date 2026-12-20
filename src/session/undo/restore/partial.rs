//! Per-file undo of verified edits in a mixed turn. Never grant a whole-file
//! restore or a force option just because some intervals belong to us.
use super::{Context, Entry, Plan, Rejection, Restore, Result, Snapshots, Step, Version, ensure};
use crate::session::undo::evidence::{Evidence, version};

impl Snapshots {
    // Only unchanged-mode regular text files are eligible. Read the immutable
    // snapshots, not the displayed patch or paths supplied by the journal.
    fn regular_text(&self, id: &str, path: &str) -> Result<(i32, Vec<u8>)> {
        let db = git2::Repository::open_bare(&self.git)?;
        let (oid, mode) = version(&db, id, path)?.context("Missing file version")?;
        ensure!(matches!(mode, 0o100644 | 0o100755), "Not a regular file");
        let blob = db.find_blob(oid)?;
        ensure!(!blob.content().contains(&0), "Cannot separate binary edits");
        Ok((mode, blob.content().to_vec()))
    }

    pub(in crate::session::undo) async fn inverse_edits(
        &self,
        evidence: &Evidence,
        end: &str,
        path: &str,
    ) -> Result<(i32, Vec<u8>)> {
        ensure!(
            evidence.can_reverse_part(path),
            "Missing verified mixed-file edits"
        );
        let (mode, recorded) = self.regular_text(end, path)?;
        let mut result = recorded.clone();
        for (before, after) in evidence.local_intervals(path) {
            let (old_mode, old) = self.regular_text(before, path)?;
            let (new_mode, new) = self.regular_text(after, path)?;
            ensure!(old_mode == mode && new_mode == mode, "File mode changed");
            result = if result == new {
                old
            } else {
                self.merge(&result, &new, &old)
                    .await
                    .context("Cannot separate overlapping edits")?
            };
        }
        ensure!(result != recorded, "No verified edits to undo");
        Ok((mode, result))
    }
}

impl Restore {
    /// Whether this action reverses only verified edits in a mixed file.
    pub fn local_only(&self) -> bool {
        self.local_only
    }

    pub(super) async fn apply_local(
        &self,
        repo: &Snapshots,
        entry: &mut Entry,
    ) -> Result<Rejection> {
        let path = self.path.as_str();
        let end = entry.end.as_deref().context("Missing turn end")?;
        let evidence = entry.evidence.as_ref().context("Missing edit evidence")?;
        ensure!(
            evidence.partial.contains(path),
            "No verified partial restore for this path"
        );
        repo.check_overlap(std::slice::from_ref(entry), &[self.path.clone()].into())?;
        let (mode, inverse) = repo.inverse_edits(evidence, end, path).await?;
        let now = repo.commit("before selective undo").await?;
        let (current_mode, current) = repo.regular_text(&now, path)?;
        ensure!(current_mode == mode, "File mode changed");
        let (_, recorded) = repo.regular_text(end, path)?;
        let result = repo
            .merge(&current, &recorded, &inverse)
            .await
            .context("File changed in the same places. Nothing was restored.")?;
        ensure!(result != current, "File already restored");
        // Record the inverse against the old turn, excluding later workspace edits.
        let blob = git2::Repository::open_bare(&repo.git)?
            .blob(&inverse)?
            .to_string();
        let revised = repo
            .revise(&self.turn, end, path, Some((&format!("{mode:o}"), &blob)))
            .await?;
        let mut remaining = repo.diff(entry.baseline(), &revised, None, path).await?;
        if !remaining.text.is_empty() {
            remaining.text = format!("External: {path}\n{}", remaining.text).into();
        }
        let plan = Plan {
            now,
            start: entry.commit.clone(),
            label: entry.label.clone(),
            steps: vec![Step {
                path: self.path.clone(),
                status: 'M',
                conflict: false,
                kept: true,
                current: Version::Merged(current),
                result: Version::Merged(result),
                source: revised.clone(),
            }],
        };
        repo.apply(&plan, false).await?;
        entry.end = Some(revised);
        if let Some(ev) = &mut entry.evidence {
            ev.partial.remove(path);
        }
        Ok(Rejection {
            turn: self.turn.clone(),
            path: Some(self.path.clone()),
            command: None,
            remaining: (!remaining.text.is_empty()).then_some(remaining),
        })
    }
}
