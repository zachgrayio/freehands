//! References into the immutable checkpoint store, not reconstructed patches.
//! Eligible only when the command intervals account for the entire transition.
use super::{Boundary, Context, Diff, Result, Snapshots, Turn, ensure, entries};
use crate::peer::paths::Paths;
use git2::{Oid, Repository};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Evidence {
    version: u8,
    intervals: Vec<Interval>,
    ownership: BTreeMap<String, Owner>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Interval {
    before: String,
    after: String,
    // Presence in this map is evidence even when there is no restore button.
    paths: BTreeMap<String, bool>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Owner {
    Local,
    External,
    Shared,
    Unknown,
    Peer(String),
}

fn version(db: &Repository, commit: &str, path: &str) -> Result<Option<(Oid, i32)>> {
    let tree = db.find_commit(Oid::from_str(commit)?)?.tree()?;
    match tree.get_path(Path::new(path)) {
        Ok(e) => Ok(Some((e.id(), e.filemode_raw()))),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
impl Evidence {
    pub fn new() -> Self {
        Self {
            version: 1,
            intervals: vec![],
            ownership: BTreeMap::new(),
        }
    }
    pub fn eligible(&self, name: &str) -> bool {
        self.version == 1 && self.ownership.get(name) == Some(&Owner::Local)
    }
    pub fn claimed(&self, name: &str) -> bool {
        self.version != 1
            || self
                .intervals
                .iter()
                .any(|i| i.paths.get(name) == Some(&true))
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
    pub fn finish(
        &mut self,
        repo: &Snapshots,
        start: &str,
        end: &str,
        since: f64,
        diff: &mut Diff,
    ) -> Result<()> {
        let db = Repository::open_bare(&repo.git)?;
        let others = repo.competing(since)?;
        // An unfinished turn can have an empty interval list even if a child
        // changed this file. Persist uncertainty, not an exclusive action.
        let unresolved = self.version != 1
            || others.iter().any(|o| {
                o.end.is_none()
                    || o.end_time.is_none()
                    || o.evidence.as_ref().is_none_or(|v| v.version != 1)
            });
        let mut text = String::new();
        for (idx, p) in diff.paths.iter().enumerate() {
            let mut owner = self.classify(&db, start, end, p).unwrap_or(Owner::Unknown);
            let mut peers = others.iter().filter_map(|e| {
                e.evidence
                    .as_ref()
                    .filter(|ev| ev.claimed(p))
                    .map(|ev| (&e.owner, ev))
            });
            if let Some((id, other)) = peers.next() {
                owner = if self.claimed(p) || peers.next().is_some() {
                    Owner::Shared
                } else if matches!(other.classify(&db, start, end, p), Ok(Owner::Local)) {
                    Owner::Peer(id.chars().take(8).collect())
                } else {
                    Owner::Unknown
                };
            }
            if unresolved {
                owner = Owner::Unknown;
            }
            let from = diff.offsets[idx];
            let to = diff
                .offsets
                .get(idx + 1)
                .copied()
                .unwrap_or(diff.text.len());
            let path = p.escape_debug();
            use std::fmt::Write;
            match &owner {
                Owner::Peer(id) => writeln!(text, "Peer {id} edited {path}")?,
                Owner::Local => text.push_str(&diff.text[from..to]),
                other => {
                    let label = match other {
                        Owner::Shared => "Shared",
                        Owner::External => "External",
                        _ => "Unknown",
                    };
                    writeln!(text, "{label}: {path} · not undoable")?;
                    text.push_str(&diff.text[from..to]);
                }
            }
            self.ownership.insert(p.clone(), owner);
        }
        diff.text = std::sync::Arc::new(text);
        diff.actions.retain(|_, a| self.eligible(&a.path));
        Ok(())
    }
}
impl Turn {
    pub(crate) async fn verified(
        &self,
        from: &str,
        coordinated: bool,
        declared: Option<&[String]>,
    ) -> Result<(Diff, Vec<String>, String)> {
        let (_lock, end) = self.repo.command_tree(Boundary::After(from.into())).await?;
        if end == from {
            return Ok((Diff::default(), vec![], end));
        }
        let mut diff = self.repo.diff(from, &end, Some(&self.start), "").await?;
        if coordinated && !diff.paths.is_empty() {
            let mut list = entries(&self.repo.session)?;
            let turn = list
                .iter_mut()
                .find(|e| e.commit == self.start)
                .context("Missing command turn")?;
            let record = turn.evidence.get_or_insert_with(Evidence::new);
            ensure!(record.version == 1, "Unsupported attribution format");
            let normalize =
                |names: &[&str]| Paths::normalize(&self.repo.root, self.repo.ignore_case, names);
            let claims = declared
                .and_then(|d| normalize(&d.iter().map(String::as_str).collect::<Vec<_>>()).ok());
            let paths = diff
                .paths
                .iter()
                .map(|p| {
                    let own = declared.is_none()
                        || claims
                            .as_ref()
                            .is_some_and(|c| normalize(&[p]).is_ok_and(|n| c.overlaps(n.keys())));
                    (p.clone(), own)
                })
                .collect::<BTreeMap<_, _>>();
            let mut command = Evidence::new();
            command.intervals.push(Interval {
                before: from.into(),
                after: end.clone(),
                paths,
            });
            let since = turn.time;
            record.intervals.extend_from_slice(&command.intervals);
            self.repo.save(&list)?;
            command.finish(&self.repo, from, &end, since, &mut diff)?;
        }
        let files = std::mem::take(&mut diff.paths);
        Ok((diff, files, end))
    }
}
