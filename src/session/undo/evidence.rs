//! References into the immutable checkpoint store, not reconstructed patches.
//! Eligible only when the command intervals account for the entire transition.
use super::{Boundary, Context, Diff, Result, Snapshots, Turn, ensure, entries};
use crate::peer::paths::Paths;
use git2::{Oid, Repository};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Evidence {
    version: u8,
    // Inline only: expose compound Git changes, never grant restore rights.
    #[serde(skip)]
    mixed_git: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) git_base: Option<String>,
    intervals: Vec<Interval>,
    ownership: BTreeMap<String, Owner>,
    // An unrelated active turn blocks exclusive Undo but not verified display.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    display_only: BTreeSet<String>,
    // A replayed journal button cannot grant itself permission to undo.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) partial: BTreeSet<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Interval {
    before: String,
    after: String,
    // Presence in this map is evidence even when there is no restore button.
    paths: BTreeMap<String, bool>,
    // Unclaimed paths already included in this command's Git disclosure.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    git: BTreeSet<String>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Owner {
    Local,
    External,
    Shared,
    Unknown,
    Peer(String),
}

pub(super) fn version(db: &Repository, commit: &str, path: &str) -> Result<Option<(Oid, i32)>> {
    let tree = db.find_commit(super::oid(commit)?)?.tree()?;
    match tree.get_path(Path::new(path)) {
        Ok(e) => Ok(Some((e.id(), e.filemode_raw()))),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn links_commands(db: &Repository, peer: &Interval, local: &Interval, path: &str) -> Result<bool> {
    let after = version(db, &peer.after, path)?;
    Ok(after != version(db, &peer.before, path)?
        && after == version(db, &local.before, path)?
        && db.graph_descendant_of(super::oid(&local.before)?, super::oid(&peer.after)?)?)
}

#[derive(Default)]
struct Attribution {
    // A complete workspace diff is appropriate only without a competing claim.
    reviewable: BTreeSet<String>,
    git: BTreeSet<String>,
    display: BTreeMap<String, Owner>,
    contributors: BTreeMap<String, String>,
    notices: Vec<(String, String)>,
}

impl Evidence {
    pub fn new() -> Self {
        Self {
            version: 1,
            mixed_git: Default::default(),
            git_base: None,
            intervals: vec![],
            ownership: BTreeMap::new(),
            display_only: BTreeSet::new(),
            partial: BTreeSet::new(),
        }
    }
    pub fn eligible(&self, name: &str) -> bool {
        self.version == 1 && self.ownership.get(name) == Some(&Owner::Local)
    }
    pub(super) fn can_reverse_part(&self, path: &str) -> bool {
        self.version == 1
            && self.git_base.is_none()
            && matches!(
                self.ownership.get(path),
                Some(Owner::Shared | Owner::Unknown)
            )
            && self.claimed(path)
    }
    pub(super) fn local_intervals<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.intervals
            .iter()
            .rev()
            .filter(move |i| self.version == 1 && i.paths.get(path) == Some(&true))
            .map(|i| (i.before.as_str(), i.after.as_str()))
    }
    pub fn claimed(&self, name: &str) -> bool {
        self.version != 1
            || self
                .intervals
                .iter()
                .any(|i| i.paths.get(name) == Some(&true))
    }
    pub(super) fn has_edits(&self) -> bool {
        self.version == 1
            && (!self.display_only.is_empty()
                || self.ownership.values().any(|v| *v == Owner::Local))
    }
    pub(super) fn visible_edit(&self, path: &str) -> Option<&str> {
        if self.eligible(path) || self.display_only.contains(path) {
            self.last_edit(path)
        } else {
            None
        }
    }
    fn last_edit(&self, path: &str) -> Option<&str> {
        self.intervals
            .iter()
            .rev()
            .find(|i| i.paths.get(path) == Some(&true))
            .map(|i| i.after.as_str())
    }
    pub fn extend(&mut self, e: &super::Entry) {
        if let Some(next) = e.evidence.as_ref().filter(|ev| ev.version == 1) {
            self.intervals.extend_from_slice(&next.intervals);
        } else {
            self.version = 0;
        }
    }
    fn classify(&self, db: &Repository, start: &str, end: &str, path: &str) -> Result<Owner> {
        let mut current = version(db, start, path)?;
        let mut local = false;
        let mut gap = false;
        for i in &self.intervals {
            if let Some(owned) = i.paths.get(path) {
                if !owned {
                    return Ok(Owner::Unknown);
                }
                gap |= version(db, &i.before, path)? != current;
                current = version(db, &i.after, path)?;
                local = true;
            }
        }
        gap |= current != version(db, end, path)?;
        Ok(match (local, gap) {
            (true, false) => Owner::Local,
            (true, true) => Owner::Shared,
            _ => Owner::External,
        })
    }
    // Suppress a notice only if Git and verified commands explain every change.
    // An unobserved write, even to the same path, still needs its own notice.
    fn shown_by_git(&self, db: &Repository, start: &str, end: &str, path: &str) -> Result<bool> {
        if !self.intervals.iter().any(|i| i.git.contains(path)) {
            return Ok(false);
        }
        let mut current = version(db, start, path)?;
        for i in &self.intervals {
            if let Some(owned) = i.paths.get(path) {
                if (!owned && !i.git.contains(path)) || version(db, &i.before, path)? != current {
                    return Ok(false);
                }
                current = version(db, &i.after, path)?;
            }
        }
        Ok(current == version(db, end, path)?)
    }
    // Classify independently of rendering: a shared path may have local
    // command patches without being safe to undo as a whole.
    fn classify_diff(
        &mut self,
        repo: &Snapshots,
        start: &str,
        end: &str,
        since: f64,
        diff: &Diff,
    ) -> Result<Attribution> {
        let mut attribution = Attribution::default();
        self.display_only.clear();
        let db = Repository::open_bare(&repo.git)?;
        let (others, uncertain) = repo.competing(since)?;
        // An unfinished turn can have an empty interval list even if a child
        // changed this file. Persist uncertainty, not an exclusive action.
        let unresolved = since < uncertain
            || self.version != 1
            || others.iter().any(|o| {
                o.end.is_none()
                    || o.end_time.is_none()
                    || o.evidence.as_ref().is_none_or(|v| v.version != 1)
            });
        for p in &diff.paths {
            let classified = self.classify(&db, start, end, p);
            let reliable = classified.is_ok() && !unresolved;
            let mut owner = classified.unwrap_or(Owner::Unknown);
            let mut peers = others.iter().filter_map(|e| {
                e.evidence
                    .as_ref()
                    .filter(|ev| ev.claimed(p))
                    .map(|ev| (&e.owner, ev))
            });
            if let Some((id, other)) = peers.next() {
                let only_peer = peers.next().is_none();
                if self.claimed(p) && only_peer && !unresolved && other.version == 1 {
                    // Even if the turn started halfway through a peer's write,
                    // its verified result can be the baseline of our retry.
                    // This identifies a contributor, not exclusive ownership.
                    if let Some(first) = self
                        .intervals
                        .iter()
                        .find(|i| i.paths.get(p) == Some(&true))
                        && let Some(last) = other
                            .intervals
                            .iter()
                            .rev()
                            .find(|i| i.paths.get(p) == Some(&true))
                        && links_commands(&db, last, first, p).unwrap_or(false)
                    {
                        attribution.notices.push((last.after.clone(), p.clone()));
                        attribution
                            .contributors
                            .insert(p.clone(), id.chars().take(8).collect());
                    }
                }
                owner = if self.claimed(p) || !only_peer {
                    Owner::Shared
                } else if matches!(other.classify(&db, start, end, p), Ok(Owner::Local)) {
                    if let Some(after) = other.last_edit(p) {
                        attribution.notices.push((after.to_owned(), p.clone()));
                    }
                    Owner::Peer(id.chars().take(8).collect())
                } else {
                    Owner::Unknown
                };
            } else if reliable
                && self.git_base.is_none()
                && !matches!(owner, Owner::Local)
                && (owner == Owner::External || self.claimed(p))
            {
                attribution.reviewable.insert(p.clone());
            } else if reliable
                && owner == Owner::Unknown
                && self.shown_by_git(&db, start, end, p).unwrap_or(false)
            {
                attribution.git.insert(p.clone());
            }
            // A command may have settled while another session is still
            // thinking or reading. Keep its verified display, but never
            // grant exclusive restore rights from incomplete evidence.
            if unresolved {
                self.ownership.insert(p.clone(), Owner::Unknown);
                if self.version != 1 || !matches!(owner, Owner::Local | Owner::Peer(_)) {
                    owner = Owner::Unknown;
                } else if owner == Owner::Local {
                    self.display_only.insert(p.clone());
                }
            } else {
                self.ownership.insert(p.clone(), owner.clone());
            }
            attribution.display.insert(p.clone(), owner);
        }
        Ok(attribution)
    }

    pub async fn finish(
        &mut self,
        repo: &Snapshots,
        start: &str,
        end: &str,
        since: f64,
        diff: &mut Diff,
        inline: bool,
    ) -> Result<()> {
        let Attribution {
            reviewable,
            git,
            display,
            contributors,
            notices,
        } = self.classify_diff(repo, start, end, since, diff)?;
        diff.peer_notices = notices;
        if !inline {
            diff.external = display
                .iter()
                .filter(|(_, owner)| **owner == Owner::External)
                .map(|(name, _)| name.clone())
                .collect();
        }
        // Read a mixed command at most once, not once per changed file.
        let mut patches = BTreeMap::<&str, String>::new();
        if !inline && self.version == 1 {
            for interval in &self.intervals {
                let needed = |name: &str| {
                    interval.paths.get(name) == Some(&true)
                        && !reviewable.contains(name)
                        && matches!(display.get(name), Some(Owner::Shared | Owner::Unknown))
                };
                if !diff.paths.iter().any(|p| needed(p)) {
                    continue;
                }
                if let Ok(part) = repo.diff(&interval.before, &interval.after, None, "").await {
                    for (idx, name) in part.paths.iter().enumerate() {
                        if needed(name)
                            && let Some((key, _)) = interval.paths.get_key_value(name)
                        {
                            patches.entry(key).or_default().push_str(part.patch(idx));
                        }
                    }
                }
            }
        }
        let mut text = String::new();
        for (idx, p) in diff.paths.iter().enumerate() {
            // A wait or read may observe only a fragment of a peer write.
            // Keep it for freshness, not as an inline edit on this command.
            let local = self.version == 1 && self.claimed(p);
            if inline
                && !local
                && !matches!(display[p], Owner::Peer(_))
                && !self.mixed_git.contains(p)
            {
                continue;
            }
            let path = p.escape_debug();
            use std::fmt::Write;
            match &display[p] {
                Owner::Peer(id) => writeln!(text, "Peer {id} edited {path}")?,
                Owner::Local => text.push_str(diff.patch(idx)),
                other => {
                    let label = match other {
                        Owner::Shared => "Shared",
                        Owner::External => "External",
                        _ => "Unknown",
                    };
                    if !inline && let Some(id) = contributors.get(p) {
                        writeln!(text, "Peer {id} edited {path}")?;
                    }
                    // Git already shows this transition. Keep subsequent verified
                    // patches, falling back to the notice if one couldn't be read.
                    if inline || !git.contains(p) || (local && !patches.contains_key(p.as_str())) {
                        writeln!(text, "{label}: {path}")?;
                    }
                    if inline || reviewable.contains(p) {
                        text.push_str(diff.patch(idx));
                    } else if let Some(part) = patches.get(p.as_str()) {
                        text.push_str(part);
                    }
                }
            }
        }
        diff.text = std::sync::Arc::new(text);
        if !inline {
            for action in diff.actions.values_mut() {
                if action.status == 'M'
                    && reviewable.contains(&action.path)
                    && self.can_reverse_part(&action.path)
                    && repo.inverse_edits(self, end, &action.path).await.is_ok()
                {
                    self.partial.insert(action.path.clone());
                    action.local_only = true;
                }
            }
        }
        diff.actions
            .retain(|_, a| self.eligible(&a.path) || a.local_only);
        Ok(())
    }
}
impl Diff {
    pub(crate) fn overlap_preview(&self, declared: &[String]) -> Option<String> {
        // Only exact file declarations, never directory contents or additions.
        let mut out = String::new();
        for (i, path) in self.paths.iter().enumerate() {
            if path.contains(char::REPLACEMENT_CHARACTER)
                || path.contains(char::is_control)
                || !declared.contains(path)
            {
                continue;
            }
            let patch = self.patch(i);
            if patch.starts_with("M ") && patch.contains("\n@@ ") {
                if out.len() + patch.len() > 4096 {
                    return None;
                }
                out.push_str(patch);
            }
        }
        (!out.is_empty()).then_some(out)
    }
    pub(super) fn patch(&self, idx: usize) -> &str {
        let end = self
            .offsets
            .get(idx + 1)
            .copied()
            .unwrap_or(self.text.len());
        &self.text[self.offsets[idx]..end]
    }
}

// Freshness must include unexpected writes. Only advertise a path as our
// edit when it was also in the command's reservation.
#[derive(Default)]
pub(crate) struct Observation {
    pub observed: Vec<String>,
    pub edited: Vec<String>,
    pub before: String,
    pub after: String,
}

impl Observation {
    pub fn restored(paths: Vec<String>) -> Self {
        Self {
            observed: paths.clone(),
            edited: paths,
            ..Self::default()
        }
    }
}

impl Turn {
    fn declared_paths(&self, diff: &Diff, declared: Option<&[String]>) -> BTreeMap<String, bool> {
        let normalize =
            |names: &[&str]| Paths::observed(&self.repo.root, self.repo.ignore_case, names);
        let claims = declared
            .and_then(|d| normalize(&d.iter().map(String::as_str).collect::<Vec<_>>()).ok());
        diff.paths
            .iter()
            .map(|p| {
                let own = declared.is_none()
                    || claims
                        .as_ref()
                        .is_some_and(|c| normalize(&[p]).is_ok_and(|n| c.overlaps(n.keys())));
                (p.clone(), own)
            })
            .collect()
    }

    pub(crate) async fn preview_diff(&self, from: &str) -> Result<Diff> {
        let diff = self.command(from, true).await?;
        if self
            .git
            .lock()
            .map_err(|_| anyhow::anyhow!("Git tracker unavailable"))?
            .moved(&self.repo)
        {
            return Ok(Default::default());
        }
        Ok(diff)
    }

    pub(crate) async fn live_patch(
        &self,
        from: &str,
        declared: Option<&[String]>,
    ) -> Result<std::sync::Arc<String>> {
        let diff = self.preview_diff(from).await?;
        if declared.is_none() || diff.paths.is_empty() {
            return Ok(diff.text);
        }
        let paths = self.declared_paths(&diff, declared);
        let mut text = String::new();
        for (i, p) in diff.paths.iter().enumerate() {
            if paths[p] {
                text.push_str(diff.patch(i));
            }
        }
        Ok(text.into())
    }

    #[cfg(test)]
    pub(crate) async fn verified(
        &self,
        from: &str,
        coordinated: bool,
        declared: Option<&[String]>,
    ) -> Result<(Diff, Observation)> {
        self.verify_targets(from, coordinated, declared, Default::default())
            .await
    }

    pub(crate) async fn verify_targets(
        &self,
        from: &str,
        coordinated: bool,
        declared: Option<&[String]>,
        targets: super::IgnoredTargets,
    ) -> Result<(Diff, Observation)> {
        let (_lock, end) = self.repo.command_tree(Boundary::After(from.into())).await?;
        let movement = self.advance_git(&end, false)?;
        let mut ignored = targets.changed(&self.repo);
        ignored.retain(|p, _| !movement.affected.contains(p));
        let mut diff = if end == from || movement.git_only {
            Diff::default()
        } else {
            self.repo.diff(from, &end, Some(&self.start), "").await?
        };
        // An ignore rule may have changed in the command itself. Never
        // duplicate a real snapshot change with a metadata-only notice.
        for path in &diff.paths {
            ignored.remove(path);
        }
        let mut edited = Vec::new();
        // Peers can request a published boundary even if no paths were authored.
        let record_interval = coordinated && (movement.git_only || !diff.paths.is_empty());
        if record_interval || !ignored.is_empty() {
            let mut list = entries(&self.repo.session)?;
            let turn = list
                .iter_mut()
                .find(|e| e.commit == self.start)
                .context("Missing command turn")?;
            turn.ignored.extend(ignored.keys().cloned());
            let since = turn.time;
            let mut command = Evidence::new();
            if record_interval {
                let record = turn.evidence.get_or_insert_with(Evidence::new);
                ensure!(record.version == 1, "Unsupported attribution format");
                let mut paths = self.declared_paths(&diff, declared);
                paths.retain(|path, declared| {
                    if movement.mixed.contains(path) {
                        *declared = false;
                        return true;
                    }
                    !movement.affected.contains(path)
                });
                edited = diff
                    .paths
                    .iter()
                    .filter(|p| paths.get(*p) == Some(&true))
                    .cloned()
                    .collect();
                command.mixed_git = movement.mixed;
                command.intervals.push(Interval {
                    before: from.into(),
                    after: end.clone(),
                    paths,
                    git: if movement.reported_mixed {
                        command.mixed_git.clone()
                    } else {
                        BTreeSet::new()
                    },
                });
                record.intervals.extend_from_slice(&command.intervals);
            }
            self.repo.save(&list)?;
            if !command.intervals.is_empty() {
                command
                    .finish(&self.repo, from, &end, since, &mut diff, true)
                    .await?;
            }
            for name in ignored.keys() {
                diff.ignored_notice(name);
            }
            diff.edits = super::CommandEdits::new(
                from,
                &end,
                edited
                    .iter()
                    .filter(|path| command.visible_edit(path).is_some()),
                &ignored,
            );
            edited.extend(ignored.into_keys());
        }
        let observed = if movement.git_only {
            movement.affected.into_iter().collect()
        } else {
            std::mem::take(&mut diff.paths)
        };
        Ok((
            diff,
            Observation {
                observed,
                edited,
                before: from.into(),
                after: end,
            },
        ))
    }
}

// A peer RPC reports command boundaries, not ownership of every path in
// those trees. Only the matching durable command record scopes the patch.
pub(crate) fn command_paths(
    session: &Path,
    before: &str,
    after: &str,
) -> Result<BTreeMap<String, bool>> {
    entries(session)?
        .into_iter()
        .rev()
        .filter(|e| Some(e.owner.as_ref()) == session.file_name())
        .filter_map(|e| e.evidence.filter(|ev| ev.version == 1))
        .flat_map(|e| e.intervals)
        .find(|i| i.before == before && i.after == after)
        .map(|i| i.paths)
        .context("Missing peer command evidence")
}

impl Evidence {
    pub(super) fn references(&self) -> impl Iterator<Item = &str> {
        self.intervals
            .iter()
            .flat_map(|i| [i.before.as_str(), i.after.as_str()])
            .chain(self.git_base.as_deref())
    }
    pub(super) fn excludes(&self, path: &str) -> bool {
        self.version != 1 || self.ownership.get(path).is_some_and(|o| *o != Owner::Local)
    }
}
