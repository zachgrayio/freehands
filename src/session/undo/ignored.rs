//! Observe explicit ignored file targets without staging them. Only live chat consumes confirmed helper edits.
use super::{Snapshots, Turn, restore};
use crate::peer::paths::Paths;
use freehands_code_mode::WriteLog;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    path::Path,
    sync::Arc,
    time::SystemTime,
};

#[derive(Clone, Copy, PartialEq)]
enum Stamp {
    Missing,
    File(u64, SystemTime),
}

fn stamp(repo: &Snapshots, name: &str) -> Option<Stamp> {
    // Reject aliases (including junctions) at both boundaries. Never descend
    // into a declared directory: a build can touch thousands of artifacts.
    Paths::normalize(&repo.root, false, &[name]).ok()?;
    match repo.root.join(name).symlink_metadata() {
        Ok(m) if m.is_file() => Some(Stamp::File(m.len(), m.modified().ok()?)),
        Err(e) if e.kind() == ErrorKind::NotFound => Some(Stamp::Missing),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct IgnoredTargets {
    files: BTreeMap<String, Image>,
    writes: WriteLog,
}

// These common private names should not be automatically displayed, even
// for a direct write. This is a precaution, not general secret detection.
fn sensitive(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || matches!(
            name.as_str(),
            "id_rsa" | "id_ed25519" | ".netrc" | ".npmrc" | "credentials" | "credentials.json"
        )
}

const FILE_LIMIT: u64 = 256 << 10;
const TURN_LIMIT: u64 = 4 << 20;

#[derive(Clone)]
struct Image {
    stamp: Stamp,
    text: Option<Arc<str>>,
}

#[derive(Clone)]
pub(super) struct Change {
    before: Image,
    after: Image,
}

impl Change {
    pub(super) fn deleted(&self) -> bool {
        self.after.stamp == Stamp::Missing
    }
    fn summary(&self) -> String {
        use Stamp::{File, Missing};
        match (self.before.stamp, self.after.stamp) {
            (Missing, File(n, _)) => format!("Created · {n} B"),
            (File(n, _), Missing) => format!("Deleted · {n} B"),
            (File(a, _), File(b, _)) => format!("Modified · {:+} B", i128::from(b) - i128::from(a)),
            (Missing, Missing) => "Created then deleted".into(),
        }
    }
}

/// In-memory images keyed by the corresponding local notice. Not serializable.
#[derive(Default)]
pub struct IgnoredPreviews(BTreeMap<String, IgnoredFile>);

/// Local display data only. No serialization, Debug output or restore capability.
#[non_exhaustive]
pub struct IgnoredFile {
    /// Workspace status and relative path, e.g. `A target/report.txt`.
    pub label: String,
    /// Text before this edit (empty for new files).
    pub before: Arc<str>,
    /// Text after this edit (empty for deletions).
    pub after: Arc<str>,
}

impl std::fmt::Debug for IgnoredPreviews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IgnoredPreviews")
            .field("count", &self.0.len())
            .finish()
    }
}

impl IgnoredPreviews {
    /// Consume the images for one disclosure, never a path from a saved journal.
    pub fn take(&mut self, heading: &str) -> Option<(Arc<str>, Arc<str>)> {
        self.0.remove(heading).map(|f| (f.before, f.after))
    }
    /// Consume the local previews keyed by the exact corresponding notice.
    pub fn into_files(self) -> impl Iterator<Item = (String, IgnoredFile)> {
        self.0.into_iter()
    }
    /// Whether there are no local disclosures to attach.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Default)]
pub(super) struct History {
    bytes: u64,
    changes: BTreeMap<String, Change>,
}

impl Snapshots {
    /// Enable bounded, volatile ignored-file previews for interactive chat only.
    pub fn with_ignored_previews(mut self, enabled: bool) -> Self {
        self.preview_ignored = enabled;
        self
    }
}

impl Turn {
    fn capture(&self, name: &str, state: Stamp) -> Option<Arc<str>> {
        if !self.repo.preview_ignored || sensitive(name) {
            return None;
        }
        let Stamp::File(size, _) = state else {
            return Some(Arc::from(""));
        };
        // Charge both sides, including repeated edits, before reading. Never
        // hold the history lock during filesystem I/O.
        {
            let mut history = self.ignored.lock().ok()?;
            if size > FILE_LIMIT || size > TURN_LIMIT - history.bytes {
                return None;
            }
            history.bytes += size;
        }
        let bytes = crate::workspace::read_file(&self.repo.root, Path::new(name), size)?;
        if bytes.len() as u64 != size
            || bytes
                .iter()
                .any(|b| matches!(b, 0..=8 | 11..=12 | 14..=31 | 127))
            || stamp(&self.repo, name)? != state
        {
            return None;
        }
        Some(Arc::from(std::str::from_utf8(&bytes).ok()?))
    }

    pub(super) fn record_ignored(
        &self,
        diff: &mut super::Diff,
        changes: &BTreeMap<String, Change>,
    ) {
        let mut history = self.ignored.lock().ok();
        for (name, change) in changes {
            diff.ignored_notice(name, Some(change));
            if let Some(h) = &mut history {
                h.changes
                    .entry(name.clone())
                    .and_modify(|prior| {
                        // Do not join private patches across an unobserved edit.
                        if prior.after.text != change.before.text {
                            prior.before.text = None;
                        }
                        prior.after = change.after.clone();
                    })
                    .or_insert_with(|| change.clone());
            }
        }
    }

    pub(super) fn finish_ignored(&self, diff: &mut super::Diff, names: &BTreeSet<String>) {
        let history = self.ignored.lock().ok();
        for name in names {
            diff.ignored_notice(name, history.as_ref().and_then(|h| h.changes.get(name)));
        }
    }

    pub(crate) fn ignored_targets(&self, declared: &[String]) -> IgnoredTargets {
        let mut targets = IgnoredTargets::default();
        if declared.is_empty() {
            return targets;
        }
        let Ok(db) = self.repo.workspace_db() else {
            return targets;
        };
        let Ok(index) = db.index() else {
            return targets;
        };
        for path in declared.iter().take(128) {
            let name = path.trim().replace('\\', "/");
            let name = name.trim_start_matches("./");
            let path = Path::new(name);
            if name.len() <= 4096
                && restore::valid(name)
                && index.get_path(path, 0).is_none()
                && let Some(value) = stamp(&self.repo, name)
                && db.status_should_ignore(path).unwrap_or(false)
            {
                targets
                    .files
                    .entry(name.to_owned())
                    .or_insert_with(|| Image {
                        stamp: value,
                        text: self.capture(name, value),
                    });
            }
        }
        targets
    }
}

impl IgnoredTargets {
    pub(crate) fn with_writes(mut self, writes: WriteLog) -> Self {
        self.writes = writes;
        self
    }

    pub(super) fn changed(self, turn: &Turn) -> BTreeMap<String, Change> {
        let writes = self.writes;
        // Only inspect paths already validated and captured before the cell.
        // Reports are hints, never filesystem inputs or evidence for Undo.
        self.files
            .into_iter()
            .filter_map(|(name, mut before)| {
                let state = stamp(&turn.repo, &name)?;
                let path = turn.repo.root.join(&name);
                let expected = (!writes.truncated
                    && writes.paths.len() <= 32
                    && writes.paths.len() == writes.fingerprints.len())
                .then(|| writes.paths.iter().rposition(|p| Path::new(p) == path))
                .flatten()
                .map(|i| &writes.fingerprints[i]);
                let text = expected
                    .filter(|hash| {
                        !hash.is_empty() && before.text.is_some() && state != Stamp::Missing
                    })
                    .and_then(|hash| {
                        turn.capture(&name, state)
                            .filter(|s| WriteLog::fingerprint(s.as_bytes()) == *hash)
                    });
                if text.is_none() {
                    // Unconfirmed changes break the chain for the turn summary.
                    before.text = None;
                }
                if state == before.stamp
                    && !matches!((&before.text, &text), (Some(a), Some(b)) if a != b)
                {
                    return None;
                }
                Some((
                    name,
                    Change {
                        before,
                        after: Image { stamp: state, text },
                    },
                ))
            })
            .collect()
    }
}

impl super::Diff {
    // No patch bytes or restore actions. Peer updates deliberately stay path-only.
    pub(super) fn ignored_notice(&mut self, name: &str, change: Option<&Change>) {
        if !restore::valid(name) || self.paths.iter().any(|p| p == name) {
            return;
        }
        self.paths.push(name.to_owned());
        self.offsets.push(self.text.len());
        let mut heading = format!("Ignored: {name}");
        if let Some(change) = change {
            heading.push_str(" · ");
            heading.push_str(&change.summary());
            if let (Some(a), Some(b)) = (&change.before.text, &change.after.text)
                && a != b
            {
                let status = if change.before.stamp == Stamp::Missing {
                    'A'
                } else {
                    'M'
                };
                self.ignored_previews.0.insert(
                    heading.clone(),
                    IgnoredFile {
                        label: format!("{status} {name}"),
                        before: a.clone(),
                        after: b.clone(),
                    },
                );
            }
        }
        let text = Arc::make_mut(&mut self.text);
        text.push_str(&heading);
        text.push('\n');
    }
}
