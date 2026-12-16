//! Reverse each selected turn in newest-first order. A later edit can be
//! retained only if Git can merge the inverse patch cleanly into today's file.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Restore {
    pub(super) turn: String,
    pub(super) before: String,
    pub(super) after: String,
    pub(super) status: char,
    pub path: String,
}
/// Display update after a completed undo. A turn, a file within a
/// turn, or one command's version of that file (never a path alone).
#[derive(Debug, Serialize, Deserialize)]
pub struct Rejection {
    turn: String,
    path: Option<String>,
    command: Option<String>,
    // Large replacement patches live in the journal's ordinary diff sidecars.
    #[serde(skip)]
    pub remaining: Option<Diff>,
}
impl Rejection {
    pub fn covers(&self, r: &Restore) -> bool {
        self.turn == r.turn
            && self.path.as_ref().is_none_or(|p| p == &r.path)
            && self.command.as_ref().is_none_or(|id| id == &r.before)
    }
    pub fn turn(&self) -> &str {
        &self.turn
    }
}
impl Restore {
    pub fn turn(&self) -> &str {
        &self.turn
    }
    pub fn action(&self) -> &'static str {
        match self.status {
            'A' => "Remove added file (keep recovery copy)",
            'D' => "Restore deleted file",
            _ => "Restore previous contents",
        }
    }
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
        if self.before != entry.commit || &self.after != end {
            for (a, b) in [
                (&entry.commit, &self.before),
                (&self.before, &self.after),
                (&self.after, end),
            ] {
                repo.git(&["merge-base", "--is-ancestor", a, b])
                    .await
                    .context("Command is outside its turn")?;
            }
            if self.before == entry.commit {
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
        let mut range = entry.clone();
        range.commit = self.before.clone();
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
        if self.before != self.turn {
            let diff = repo
                .diff(&self.turn, &revised, Some(&self.turn), &self.path)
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
                .unwrap_or(Missing))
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
                let Object { mode, .. } = recorded else {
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
                before = Object {
                    mode,
                    id: id.trim().into(),
                };
            }
        }
        let object = match &before {
            Object { mode, id } => Some((mode.as_str(), id.as_str())),
            Missing => None,
            Merged(_) => unreachable!(),
        };
        repo.revise(&self.turn, end, path, object).await
    }
}

pub(super) fn valid(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\u{fffd}', '\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|s| !s.is_empty() && !s.eq_ignore_ascii_case(".git") && !s.ends_with(['.', ' ']))
}
#[derive(Clone, PartialEq)]
enum Version {
    Missing,
    Object { mode: String, id: String },
    Merged(Vec<u8>),
}
use Version::*;
#[derive(PartialEq)]
pub struct Step {
    pub path: String,
    pub status: char,
    pub conflict: bool,
    pub kept: bool,
    current: Version,
    result: Version,
    source: String,
}
pub struct Plan {
    now: String,
    pub steps: Vec<Step>,
    start: String,
    pub label: String,
}
impl Plan {
    pub fn rejection(&self) -> Rejection {
        Rejection {
            turn: self.start.clone(),
            path: None,
            command: None,
            remaining: None,
        }
    }
    pub fn conflicts(&self) -> impl Iterator<Item = &str> {
        self.steps
            .iter()
            .filter(|s| s.conflict)
            .map(|s| s.path.as_str())
    }
}
fn same_folder(dir: &Path, root: &Path) -> bool {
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
    fn check_overlap(&self, range: &[Entry]) -> Result<()> {
        let first = &range[0];
        let end = range
            .last()
            .unwrap()
            .end_time
            .context("Missing turn end time")?;
        for item in fs::read_dir(self.session.parent().unwrap())? {
            let dir = item?.path();
            if dir == self.session
                || !dir.join("snapshots.json").exists()
                || !same_folder(&dir, &self.root)
            {
                continue;
            }
            for other in entries(&dir)? {
                if Some(other.owner.as_ref()) != dir.file_name()
                    || range.iter().any(|e| e.commit == other.commit)
                {
                    continue;
                }
                ensure!(
                    other.time >= end || other.end_time.is_some_and(|t| t <= first.time),
                    "Another session overlapped this turn in the same folder. Authorship is ambiguous."
                );
            }
        }
        Ok(())
    }
    fn check_path(&self, path: &str) -> Result<()> {
        ensure!(valid(path), "Unsafe restore path: {path:?}");
        let target = self.root.join(path);
        let mut at = self.root.clone();
        for part in path.split('/') {
            at.push(part);
            let m = match at.symlink_metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(e.into()),
            };
            if at != target {
                ensure!(
                    m.is_dir() && resolved(&at)? == at,
                    "Unsafe parent of {path}"
                );
            }
            if m.is_dir() {
                match at.join(".git").symlink_metadata() {
                    Ok(_) => {
                        anyhow::bail!("Cannot restore: nested Git repository at {}", at.display())
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
                // Never recursively delete a directory: it may include a nested
                // repo, an unreadable child, or data absent from the snapshot.
                ensure!(
                    at != target,
                    "Cannot replace directory at {path}; check for a nested Git repository"
                );
            }
        }
        Ok(())
    }
    async fn tree(&self, id: &str, paths: &[&str]) -> Result<HashMap<String, Version>> {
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
                    Object {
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
            Object { mode, id } if matches!(mode.as_str(), "100644" | "100755") => {
                self.bytes(&["cat-file", "blob", id]).await?
            }
            Merged(data) => data.clone(),
            _ => return Ok(None),
        };
        Ok((!bytes.contains(&0)).then_some(bytes))
    }
    async fn merged(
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
    async fn plan(&self, range: &[Entry], only: &[String]) -> Result<Plan> {
        ensure!(
            !range.is_empty() && range.iter().all(|e| e.end.is_some()),
            "No recorded turn end. Review the changes in Git instead."
        );
        self.check_overlap(range)?;
        let mut paths = BTreeSet::new();
        for e in range {
            let end = e.end.as_ref().unwrap();
            valid_id(&e.commit)?;
            valid_id(end)?;
            for name in self
                .git(&[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    &e.commit,
                    end,
                    "--",
                ])
                .await?
                .split_terminator('\0')
            {
                if only.is_empty() || only.iter().any(|p| p == name) {
                    paths.insert(name.to_owned());
                }
            }
        }
        let now = self.commit("before safe restore").await?;
        let names: Vec<_> = paths.iter().map(String::as_str).collect();
        let mut trees = HashMap::new();
        for id in std::iter::once(&now).chain(
            range
                .iter()
                .flat_map(|e| [&e.commit, e.end.as_ref().unwrap()]),
        ) {
            trees.insert(id, self.tree(id, &names).await?);
        }
        let start = &range[0].commit;
        let mut steps = Vec::new();
        for path in names {
            let get = |id: &String| trees[id].get(path).unwrap_or(&Missing);
            let current = get(&now);
            let mut result = current.clone();
            let mut source = &now;
            let mut conflict = false;
            let mut kept = false;
            for e in range.iter().rev() {
                let (before, after) = (get(&e.commit), get(e.end.as_ref().unwrap()));
                if before == after {
                    continue;
                }
                if &result == after {
                    result = before.clone();
                    source = &e.commit;
                    continue;
                }
                if let Some(merged) = self.merged(&result, after, before).await? {
                    result = Merged(merged);
                    kept = true;
                    continue;
                }
                conflict = true;
                source = start;
                result = get(start).clone();
                break;
            }
            if &result == current
                || matches!(&result,Merged(bytes) if self.text(current).await?.as_ref()==Some(bytes))
            {
                continue;
            }
            self.check_path(path)?;
            for version in [current, &result] {
                ensure!(
                    !matches!(version,Object{mode,..} if mode=="160000"),
                    "Cannot restore nested Git repository at {path}"
                );
            }
            let status = match (current, &result) {
                (Missing, _) => 'D',
                (_, Missing) => 'A',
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
    pub(super) async fn apply(&self, plan: &Plan, force: bool) -> Result<()> {
        if !force && let Some(path) = plan.conflicts().next() {
            anyhow::bail!("{path} changed in the same places. Nothing was restored.")
        }
        // Preflight all files (including ignored files at a deleted path)
        // before changing any. Use literal pathspecs even for [glob] names.
        for step in &plan.steps {
            self.check_path(&step.path)?;
            let target = self.root.join(&step.path);
            if step.current == Missing {
                ensure!(
                    matches!(target.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
                    "Path already exists: {}",
                    step.path
                );
            }
        }
        // `plan` committed the worktree into our private index. Refuse any
        // new writes observed since then, including while preparing merges.
        for chunk in plan.steps.chunks(200) {
            let mut args = vec![
                "--literal-pathspecs",
                "diff-files",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--",
            ];
            args.extend(chunk.iter().map(|s| s.path.as_str()));
            self.bytes(&args)
                .await
                .context("Files changed while preparing undo. Review again.")?;
        }
        let mut checkout = BTreeMap::<&str, Vec<&str>>::new();
        for step in &plan.steps {
            let target = self.root.join(&step.path);
            match &step.result {
                Missing => {
                    fs::remove_file(&target)?;
                    for parent in target.ancestors().skip(1) {
                        if parent == self.root || fs::remove_dir(parent).is_err() {
                            break;
                        }
                    }
                }
                Merged(bytes) => {
                    use std::io::Write;
                    let mode = target.symlink_metadata()?;
                    ensure!(mode.is_file(), "Not a regular file");
                    storage::replace(&target, |f| {
                        f.write_all(bytes)?;
                        f.set_permissions(mode.permissions())?;
                        Ok(())
                    })?;
                }
                Object { .. } => checkout.entry(&step.source).or_default().push(&step.path),
            }
        }
        for (id, paths) in checkout {
            for chunk in paths.chunks(200) {
                let mut args = vec!["--literal-pathspecs", "checkout", id, "--"];
                args.extend_from_slice(chunk);
                self.git(&args).await?;
            }
        }
        Ok(())
    }
    pub async fn preview(&self, from: Option<&str>) -> Result<Plan> {
        let _lock = self.lock().await?;
        let list = entries(&self.session)?;
        let at = match from {
            Some(id) => list.iter().position(|e| e.commit == id),
            None => list.len().checked_sub(1),
        }
        .context("Nothing to undo in this session")?;
        self.plan(&list[at..], &[]).await
    }
    pub async fn undo(&self, preview: &Plan, force: bool) -> Result<Option<Recovery>> {
        let _lock = self.lock().await?;
        let mut list = entries(&self.session)?;
        let at = list
            .iter()
            .position(|e| e.commit == preview.start)
            .context("No such checkpoint")?;
        let plan = self.plan(&list[at..], &[]).await?;
        ensure!(
            plan.steps == preview.steps,
            "Files changed since confirmation. Review again."
        );
        self.apply(&plan, force).await?;
        list.truncate(at);
        self.save(&list)?;
        let paths: Vec<_> = plan.conflicts().map(str::to_owned).collect();
        if paths.is_empty() {
            return Ok(None);
        }
        Ok(Some(Recovery {
            before: plan.now,
            after: self.commit("after forced restore").await?,
            paths,
        }))
    }
}

pub struct Recovery {
    before: String,
    after: String,
    pub paths: Vec<String>,
}
impl Recovery {
    pub async fn put_back(&self, repo: &Snapshots) -> Result<()> {
        let _lock = repo.lock().await?;
        let e = Entry {
            commit: self.before.clone(),
            label: String::new(),
            time: now(),
            end: Some(self.after.clone()),
            owner: String::new(),
            end_time: Some(now()),
        };
        let plan = repo.plan(&[e], &self.paths).await?;
        repo.apply(&plan, false).await
    }
}
