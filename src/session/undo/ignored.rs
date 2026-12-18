//! Observe explicit ignored file targets without staging or reading their contents.
use super::{Snapshots, Turn, restore};
use crate::peer::paths::Paths;
use std::{collections::BTreeMap, io::ErrorKind, path::Path, time::SystemTime};

#[derive(PartialEq)]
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
pub(crate) struct IgnoredTargets(BTreeMap<String, Stamp>);

impl Turn {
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
                targets.0.insert(name.to_owned(), value);
            }
        }
        targets
    }
}

impl IgnoredTargets {
    pub(super) fn changed(self, repo: &Snapshots) -> BTreeMap<String, bool> {
        self.0
            .into_iter()
            .filter_map(|(name, old)| {
                let new = stamp(repo, &name)?;
                (new != old).then_some((name, matches!(new, Stamp::Missing)))
            })
            .collect()
    }
}

impl super::Diff {
    // This is a notice, not a file patch. There is no restore action.
    pub(super) fn ignored_notice(&mut self, name: &str) {
        if !restore::valid(name) || self.paths.iter().any(|p| p == name) {
            return;
        }
        self.paths.push(name.to_owned());
        self.offsets.push(self.text.len());
        let text = std::sync::Arc::make_mut(&mut self.text);
        text.push_str("Ignored: ");
        text.push_str(name);
        text.push('\n');
    }
}
