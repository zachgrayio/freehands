//! Read the recorded trees, check session overlap and plan each reverse merge.
use super::{
    Context, Entry, HashMap, Path, Plan, Result, Snapshots, Step, Version, ensure, entries, fs,
    resolved, valid_id,
};
use std::collections::BTreeSet;

pub(in crate::session::undo) fn same_folder(dir: &Path, root: &Path) -> bool {
    [("session.json", "cwd"), ("config.json", "workdir")]
        .into_iter()
        .any(|(file, key)| {
            fs::read(dir.join(file))
                .ok()
                .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok())
                .and_then(|v| resolved(Path::new(v[key].as_str()?)).ok())
                .is_some_and(|p| p == root)
        })
}

impl Snapshots {
    pub(in crate::session::undo) fn competing(&self, since: f64) -> Result<Vec<Entry>> {
        Ok(self.competing_after(since, since)?.0)
    }

    // A migration needs all completed claims (even before the first turn),
    // but a crash verified before the session's baseline is no longer active.
    pub(in crate::session::undo) fn competing_after(
        &self,
        since: f64,
        baseline: f64,
    ) -> Result<(Vec<Entry>, bool)> {
        let mut interrupted = false;
        let mut peers = vec![];
        let sessions_dir = self
            .session
            .parent()
            .context("Missing sessions parent directory")?;
        for item in fs::read_dir(sessions_dir)? {
            let dir = item?.path();
            if dir == self.session
                || !dir.join("snapshots.json").exists()
                || !same_folder(&dir, &self.root)
            {
                continue;
            }
            let verified = fs::read(dir.join("verified-until.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<f64>(&bytes).ok())
                .unwrap_or(0.);
            let list = match entries(&dir) {
                Ok(list) => list,
                Err(e) => {
                    let modified = fs::metadata(dir.join("snapshots.json"))?
                        .modified()?
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_secs_f64();
                    if modified > verified || verified > baseline {
                        return Err(e);
                    }
                    interrupted = true;
                    continue;
                }
            };
            for other in list {
                if other.end_time.is_none() && other.time <= verified && verified <= baseline {
                    interrupted = true;
                    continue;
                }
                if Some(other.owner.as_ref()) == dir.file_name()
                    && !other.end_time.is_some_and(|t| t <= since)
                {
                    peers.push(other);
                }
            }
        }
        // A session can migrate while a peer is still reading the workspace.
        // Read archives *after* live metadata and deduplicate during handoff.
        let archive = self.git.join("departures");
        if archive.try_exists()? {
            let mut seen = peers
                .iter()
                .map(|e| (e.owner.clone(), e.commit.clone()))
                .collect::<BTreeSet<_>>();
            for mover in fs::read_dir(archive)? {
                let mover = mover?;
                let id = mover.file_name();
                if Some(id.as_os_str()) == self.session.file_name() {
                    continue;
                }
                for other in entries(&mover.path())? {
                    if other.owner.as_str() == id
                        && !other.end_time.is_some_and(|t| t <= since)
                        && seen.insert((other.owner.clone(), other.commit.clone()))
                    {
                        peers.push(other);
                    }
                }
            }
        }
        Ok((peers, interrupted))
    }
    pub(super) fn check_overlap(&self, range: &[Entry], paths: &BTreeSet<String>) -> Result<()> {
        let end = range
            .last()
            .and_then(|e| e.end_time)
            .context("Missing turn end time")?;
        for other in self.competing(range[0].time)? {
            if range.iter().any(|e| e.commit == other.commit) {
                continue;
            }
            if let Some(evidence) = &other.evidence
                && range.iter().all(|e| e.evidence.is_some())
            {
                ensure!(
                    paths.is_empty() || (other.end.is_some() && other.end_time.is_some()),
                    "Peer {} has an unfinished checkpoint. Cannot verify ownership before restoring.",
                    other.owner.chars().take(8).collect::<String>()
                );
                for p in paths {
                    ensure!(
                        !evidence.claimed(p),
                        "Peer {} also edited {p}. Review the changes before restoring.",
                        other.owner.chars().take(8).collect::<String>()
                    );
                }
            } else {
                ensure!(
                    other.time >= end,
                    "Another session overlapped this turn in the same folder. Authorship is ambiguous."
                );
            }
        }
        Ok(())
    }
    pub(super) async fn tree(&self, id: &str, paths: &[&str]) -> Result<HashMap<String, Version>> {
        valid_id(id)?;
        let mut result = HashMap::new();
        for chunk in paths.chunks(200) {
            let mut args = vec![
                "--literal-pathspecs",
                "ls-tree",
                "-r",
                "-z",
                "--full-tree",
                id,
                "--",
            ];
            args.extend_from_slice(chunk);
            for row in self.git(&args).await?.split_terminator('\0') {
                let (meta, path) = row.split_once('\t').context("Invalid tree record")?;
                let mut fields = meta.split_whitespace();
                let mode = fields.next().context("Missing file mode")?;
                let id = fields.nth(1).context("Missing object ID")?;
                result.insert(
                    path.into(),
                    Version::Object {
                        mode: mode.into(),
                        id: id.into(),
                    },
                );
            }
        }
        Ok(result)
    }
    async fn text(&self, v: &Version) -> Result<Option<Vec<u8>>> {
        let bytes = match v {
            Version::Object { mode, id } if matches!(mode.as_str(), "100644" | "100755") => {
                self.bytes(&["cat-file", "blob", id]).await?
            }
            Version::Merged(data) => data.clone(),
            _ => return Ok(None),
        };
        Ok((!bytes.contains(&0)).then_some(bytes))
    }
    pub(super) async fn merged(
        &self,
        ours: &Version,
        base: &Version,
        theirs: &Version,
    ) -> Result<Option<Vec<u8>>> {
        let (Some(ours), Some(base), Some(theirs)) = (
            self.text(ours).await?,
            self.text(base).await?,
            self.text(theirs).await?,
        ) else {
            return Ok(None);
        };
        Ok(self.merge(&ours, &base, &theirs).await.ok())
    }
    pub(super) async fn plan(&self, range: &[Entry], only: &[String]) -> Result<Plan> {
        ensure!(
            !range.is_empty() && range.iter().all(|e| e.end.is_some()),
            "No recorded turn end. Review the changes in Git instead."
        );

        let mut paths = BTreeSet::new();
        for e in range {
            let end = e.end.as_ref().context("Missing turn end commit")?;
            valid_id(e.baseline())?;
            valid_id(end)?;
            for name in self
                .git(&[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    e.baseline(),
                    end,
                    "--",
                ])
                .await?
                .split_terminator('\0')
            {
                if !only.is_empty() && !only.iter().any(|p| p == name) {
                    continue;
                }
                if e.evidence.as_ref().is_some_and(|v| !v.eligible(name)) {
                    ensure!(
                        only.is_empty(),
                        "Cannot restore {name}: shared or uncertain authorship"
                    );
                    continue;
                }
                if only.is_empty() || only.iter().any(|p| p == name) {
                    paths.insert(name.to_owned());
                }
            }
        }
        self.check_overlap(range, &paths)?;
        let now = self.commit("before safe restore").await?;
        let names: Vec<_> = paths.iter().map(String::as_str).collect();
        let mut trees = HashMap::new();
        let mut ids = vec![&now];
        for e in range {
            ids.push(e.baseline());
            ids.push(e.end.as_ref().context("Missing turn end commit")?);
        }
        for id in ids {
            trees.insert(id, self.tree(id, &names).await?);
        }
        let start = &range[0].commit;
        let mut steps = Vec::new();
        for path in names {
            let get = |id: &String| trees[id].get(path).unwrap_or(&Version::Missing);
            let current = get(&now);
            let mut result = current.clone();
            let mut source = &now;
            let mut conflict = false;
            let mut kept = false;
            for e in range.iter().rev() {
                let end = e.end.as_ref().context("Missing turn end commit")?;
                let (before, after) = (get(e.baseline()), get(end));
                if e.evidence.as_ref().is_some_and(|v| !v.eligible(path)) && before != after {
                    anyhow::bail!("Cannot undo across a peer or unverified change to {path}");
                }
                if before == after {
                    continue;
                }
                if &result == after {
                    result = before.clone();
                    source = e.baseline();
                    continue;
                }
                if let Some(merged) = self.merged(&result, after, before).await? {
                    result = Version::Merged(merged);
                    kept = true;
                    continue;
                }
                conflict = true;
                source = range[0].baseline();
                result = get(source).clone();
                break;
            }
            if &result == current
                || matches!(&result, Version::Merged(bytes) if self.text(current).await?.as_ref()==Some(bytes))
            {
                continue;
            }
            self.check_path(path)?;
            for version in [current, &result] {
                ensure!(
                    !matches!(version, Version::Object { mode, .. } if mode == "160000"),
                    "Cannot restore nested Git repository at {path}"
                );
            }
            let status = match (current, &result) {
                (Version::Missing, _) => 'D',
                (_, Version::Missing) => 'A',
                _ => 'M',
            };
            steps.push(Step {
                path: path.into(),
                status,
                conflict,
                kept,
                current: current.clone(),
                result,
                source: if source == &now {
                    String::new()
                } else {
                    source.clone()
                },
            });
        }
        Ok(Plan {
            steps,
            start: start.clone(),
            label: range[0].label.clone(),
            now,
        })
    }
}
