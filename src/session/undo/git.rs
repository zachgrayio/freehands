//! All snapshot Git processes use the shell runner's terminal isolation, but
//! never a shell. Only discovery commands run outside the private Git dir.
use super::{Context, Path, PathBuf, Result, Snapshots, ensure, fs, storage};
use std::{io::Write, process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;

const IGNORED: &str = "\nnode_modules/\n.venv/\nvenv/\n__pycache__/\n*.pyc\n.mypy_cache/\n.pytest_cache/\n.ruff_cache/\n.tox/\n.DS_Store\n";
pub(super) const TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn resolved(path: &Path) -> Result<PathBuf> {
    let path = path.canonicalize()?;
    #[cfg(windows)]
    if let Some(s) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        return Ok(if let Some(unc) = s.strip_prefix(r"UNC\") {
            format!(r"\\{unc}").into()
        } else {
            s.into()
        });
    }
    Ok(path)
}

pub(crate) fn ignores_case(dir: &Path) -> bool {
    let entries = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(200)
        .map(|e| e.path());
    for path in entries.chain(std::iter::once(dir.to_owned())) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let swapped: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_lowercase() {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect();
        if name == swapped {
            continue;
        }
        let other = path.with_file_name(swapped);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let Ok(a) = path.symlink_metadata() else {
                continue;
            };
            return other
                .symlink_metadata()
                .is_ok_and(|b| a.ino() == b.ino() && a.dev() == b.dev());
        }
        #[cfg(not(unix))]
        return other.exists() && other.canonicalize().ok() == path.canonicalize().ok();
    }
    false
}

fn literal(path: &str) -> String {
    let mut result = String::from("/");
    for c in path.chars() {
        if "*?[]\\!# ".contains(c) {
            result.push('\\')
        }
        result.push(c);
    }
    result
}

pub(super) async fn run(dir: &Path, repo: Option<&Snapshots>, args: &[&str]) -> Result<Vec<u8>> {
    run_with_index(dir, repo, args, None, false).await
}

pub(crate) async fn project_git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run_with_index(dir, None, args, None, true).await
}
async fn run_with_index(
    dir: &Path,
    repo: Option<&Snapshots>,
    args: &[&str],
    index: Option<&Path>,
    project: bool,
) -> Result<Vec<u8>> {
    let mut cmd = crate::shell::command("git");
    let git = cmd.command_mut();
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            git.env_remove(key);
        }
    }
    if repo.is_some() && args.first() == Some(&"add") {
        // The private snapshot retry below matches Git diagnostics, not paths.
        git.env("LC_ALL", "C");
    }
    if let Some(index) = index {
        git.env("GIT_INDEX_FILE", index);
    }
    git.current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for option in [
        "core.fsmonitor=false",
        "core.quotePath=false",
        "filter.lfs.smudge=",
        "filter.lfs.clean=",
        "filter.lfs.process=",
        "filter.lfs.required=false",
        "core.hooksPath=/dev/null",
        "user.name=freehands",
        "user.email=freehands@localhost",
        "commit.gpgsign=false",
        "maintenance.auto=false",
    ] {
        // Project merges use the developer's own identity, but not executable filters or signing.
        if !project
            || matches!(
                option,
                "core.fsmonitor=false"
                    | "core.quotePath=false"
                    | "commit.gpgsign=false"
                    | "maintenance.auto=false"
                    | "core.hooksPath=/dev/null"
            )
        {
            git.arg("-c").arg(option);
        }
    }
    // Repository-local custom clean/smudge commands are executable code.
    // Do not invoke them while preparing an untrusted checkout.
    if project && args.first() != Some(&"init") {
        let db = git2::Repository::discover(dir)?;
        let cfg = db.config()?;
        let mut entries = cfg.entries(Some("^(filter|merge)\\."))?;
        while let Some(entry) = entries.next() {
            let entry = entry?;
            let key = entry.name()?;
            if let Some((_, action)) = key.rsplit_once('.') {
                // Fail closed on a custom merge instead of invoking a project program.
                let value = match action {
                    "driver" if key.starts_with("merge.") => "false",
                    _ if !key.starts_with("filter.") => continue,
                    "smudge" | "clean" | "process" => "",
                    "required" => "false",
                    _ => continue,
                };
                git.arg("-c").arg(format!("{key}={value}"));
            }
        }
    }
    if let Some(s) = repo {
        if s.ignore_case {
            git.args(["-c", "core.ignorecase=true"]);
        }
        git.arg("--git-dir").arg(&s.git).arg("--work-tree").arg(dir);
    }
    git.args(args);
    // The private repo is serialized by freehand.lock. Never clean up a
    // different index (project, temporary, or a pre-existing writer's).
    let private_lock = repo
        .filter(|_| {
            index.is_none() && matches!(args.first(), Some(&"add" | &"commit" | &"update-index"))
        })
        .map(|s| s.git.join("index.lock"))
        .filter(|path| matches!(path.try_exists(), Ok(false)));
    let mut child = tokio::task::spawn_blocking(move || cmd.spawn()).await??;
    let mut stdout = child.stdout().take().context("Missing git stdout pipe")?;
    let mut stderr = child.stderr().take().context("Missing git stderr pipe")?;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    #[cfg(test)]
    let timeout = repo.map_or(TIMEOUT, |r| r.timeout);
    #[cfg(not(test))]
    let timeout = TIMEOUT;
    let read = tokio::time::timeout(timeout, async {
        // Make the simulated timeout deterministic even when Git has already
        // exited before the first poll on a loaded test runner.
        #[cfg(test)]
        if timeout.is_zero() {
            std::future::pending::<()>().await;
        }

        tokio::try_join!(
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
            child.inner_mut().wait()
        )
    })
    .await;
    if read.is_err() {
        let _ = child.start_kill();
        let stopped = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        if matches!(stopped, Ok(Ok(_)))
            && let Some(path) = private_lock
        {
            remove_private_lock(&path);
        }
    }
    let (_, _, status) = read.context(if project {
        "Git operation took longer than 30s"
    } else {
        "Snapshot took longer than 30s"
    })??;
    ensure!(
        status.success(),
        "git {}: {}",
        args[0],
        String::from_utf8_lossy(&err)
            .trim()
            .chars()
            .take(500)
            .collect::<String>()
    );
    Ok(out)
}

// Called only while holding freehand.lock. On Windows an older client may
// not participate in that lock. Use a single exclusive delete-on-close open,
// not a probe followed by an unlink that could race a replacement writer.
fn remove_private_lock(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let _ = fs::File::options()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path);
    }
    #[cfg(unix)]
    let _ = fs::remove_file(path);
}

fn vanished_during_add(message: &str) -> bool {
    message.starts_with("git add: ")
        && message.lines().any(|line| {
            (line.contains("unable to stat '") || line.contains("open(\""))
                && line.ends_with(": No such file or directory")
        })
}

impl Snapshots {
    pub(super) async fn lock(&self) -> Result<storage::LockGuard> {
        fs::create_dir_all(&self.git)?;
        let start = std::time::Instant::now();
        let path = self.git.join("freehand.lock");
        loop {
            if let Some(file) = storage::try_lock(&path)? {
                let index_lock = self.git.join("index.lock");
                // POSIX clients share our flock. On Windows also allow a grace
                // period for legacy Git writers between close and rename.
                if cfg!(unix)
                    || index_lock.symlink_metadata().is_ok_and(|meta| {
                        meta.is_file()
                            && meta
                                .modified()
                                .ok()
                                .and_then(|t| t.elapsed().ok())
                                .is_some_and(|age| age >= TIMEOUT * 2)
                    })
                {
                    remove_private_lock(&index_lock);
                }
                return Ok(storage::LockGuard(file));
            }
            ensure!(start.elapsed() < TIMEOUT, "Snapshot repository is busy");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    pub(super) async fn bytes(&self, args: &[&str]) -> Result<Vec<u8>> {
        run(&self.root, Some(self), args).await
    }
    pub(super) async fn git(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.bytes(args).await?)?)
    }
    async fn init(&self) -> Result<()> {
        if self.git.join("HEAD").exists() {
            // Migrate legacy shared object databases under freehand.lock.
            // Never detach until every reachable object is private.
            let alternates = self.git.join("objects/info/alternates");
            if alternates.try_exists()? {
                self.git(&["repack", "-a", "-d"]).await?;
                fs::remove_file(alternates)?;
            }
            return Ok(());
        }
        // Matching formats let private snapshots compare tree entries and
        // compute pending merges without mixing incompatible object stores.
        if git2::Repository::discover(&self.root)
            .is_ok_and(|db| db.object_format() == git2::ObjectFormat::Sha256)
        {
            self.git(&["init", "-q", "--object-format=sha256"]).await?;
        } else {
            self.git(&["init", "-q"]).await?;
        }
        fs::create_dir_all(self.git.join("info"))?;
        self.exclude(IGNORED)?;
        fs::write(
            self.git.join("workdir"),
            format!("{}\n", self.root.display()),
        )?;
        // Never import a project index referencing objects owned by a
        // mutable checkout. Stage the real worktree into our own ODB.
        Ok(())
    }
    fn exclude(&self, patterns: &str) -> Result<()> {
        Ok(fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.git.join("info/exclude"))?
            .write_all(patterns.as_bytes())?)
    }
    // `git add -A` keeps updating previously indexed files even after new
    // ignore rules cover them. Retire these at a turn boundary, never in
    // the middle of taking a command's before/after snapshots.
    pub(super) async fn refresh_ignores(&self) -> Result<()> {
        if !self.git.join("index").exists() {
            return Ok(());
        }
        // Reconsider oversize files at the next turn boundary, not halfway
        // through an edit (which could make Undo delete a pre-existing file).
        let exclude = self.git.join("info/exclude");
        if let Ok(contents) = fs::read_to_string(&exclude)
            && let Some((prefix, extra)) = contents.split_once(IGNORED)
            && !extra.is_empty()
        {
            fs::write(exclude, format!("{prefix}{IGNORED}"))?;
        }
        let ignored = self
            .git(&["ls-files", "-ci", "--exclude-standard", "-z"])
            .await?;
        if ignored.is_empty() {
            return Ok(());
        }
        // The real index wins (including files staged with `git add -f`).
        // Ask Git from our workspace so subdirectories and worktrees use
        // the right index and path prefix. Never write the project's index.
        let tracked = match git2::Repository::discover(&self.root) {
            Ok(_) => run(&self.root, None, &["ls-files", "--cached", "-z"]).await?,
            Err(e) if e.code() == git2::ErrorCode::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let tracked = tracked
            .split(|b| *b == 0)
            .collect::<std::collections::HashSet<_>>();
        let mut remove = vec!["update-index", "--force-remove", "--"];
        let mut bytes = 0;
        for path in ignored.split_terminator('\0') {
            if tracked.contains(path.as_bytes()) {
                continue;
            }
            remove.push(path);
            bytes += path.len() + 3;
            if bytes > 8192 {
                self.bytes(&remove).await?;
                remove.truncate(3);
                bytes = 0;
            }
        }
        if remove.len() > 3 {
            self.bytes(&remove).await?;
        }
        Ok(())
    }

    pub(super) async fn stage(&self) -> Result<()> {
        self.init().await?;
        // A disjoint writer may rename a temporary file after Git enumerates
        // the workspace but before it stats that file. Re-scan exclusions as
        // well as the private index. Never re-run a commit or a user command.
        for delay in [10, 30, 90] {
            match self.stage_once().await {
                Err(e) if vanished_during_add(&e.to_string()) => {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                result => return result,
            }
        }
        self.stage_once().await
    }

    async fn stage_once(&self) -> Result<()> {
        let mut unborn = Vec::new();
        let mut big = String::new();
        let others = self
            .git(&["ls-files", "--others", "--exclude-standard", "-z"])
            .await?;
        for name in others.split_terminator('\0') {
            let path = self.root.join(name);
            if let Some(folder) = name.strip_suffix('/') {
                if run(&path, None, &["rev-parse", "--verify", "-q", "HEAD"])
                    .await
                    .is_err()
                {
                    unborn.push(format!(":(exclude,literal){folder}"));
                }
            } else if path.symlink_metadata().is_ok_and(|m| m.len() > 1 << 20) {
                if name.contains(['\r', '\n']) {
                    unborn.push(format!(":(exclude,literal){name}"));
                    continue;
                }
                big.push_str(&literal(name));
                big.push('\n');
            }
        }
        if !big.is_empty() {
            self.exclude(&big)?;
        }
        let mut args = vec!["add", "-A", "--", "."];
        args.extend(unborn.iter().map(String::as_str));
        self.git(&args).await?;
        Ok(())
    }
    pub(super) async fn commit(&self, label: &str) -> Result<String> {
        self.stage().await?;
        self.git(&["commit", "-q", "--allow-empty", "--no-verify", "-m", label])
            .await?;
        Ok(self.git(&["rev-parse", "HEAD"]).await?.trim().into())
    }
    // Build a revised turn from its recorded tree, never from today's workspace.
    // Nothing here may disturb the index used by the pending restore's preflight.
    pub(super) async fn revise(
        &self,
        turn: &str,
        end: &str,
        path: &str,
        version: Option<(&str, &str)>,
    ) -> Result<String> {
        let tmp = tempfile::tempdir()?;
        let index = tmp.path().join("index");
        let indexed = async |args: &[&str]| {
            run_with_index(&self.root, Some(self), args, Some(&index), false).await
        };
        indexed(&["read-tree", end]).await?;
        match version {
            None => {
                indexed(&["update-index", "--force-remove", "--", path]).await?;
            }
            Some((mode, id)) => {
                indexed(&["update-index", "--add", "--cacheinfo", mode, id, path]).await?;
            }
        }
        let tree = String::from_utf8(indexed(&["write-tree"]).await?)?;
        let id = self
            .git(&[
                "commit-tree",
                tree.trim(),
                "-p",
                end,
                "-m",
                "after file undo",
            ])
            .await?;
        let id = id.trim();
        // The revised turn is a side branch, not the private workspace HEAD.
        self.git(&["update-ref", &format!("refs/freehand/undo/{turn}"), id])
            .await?;
        Ok(id.into())
    }
    pub(super) async fn merge(&self, ours: &[u8], base: &[u8], theirs: &[u8]) -> Result<Vec<u8>> {
        let tmp = tempfile::tempdir()?;
        for (name, data) in [
            ("current", ours),
            ("turn-end", base),
            ("turn-start", theirs),
        ] {
            fs::write(tmp.path().join(name), data)?;
        }
        run(
            tmp.path(),
            None,
            &["merge-file", "-p", "current", "turn-end", "turn-start"],
        )
        .await
    }
}

#[test]
fn retry_only_transient_private_staging_errors() {
    assert!(vanished_during_add(
        "git add: fatal: unable to stat 'case1/adapter0.sh.new': No such file or directory"
    ));
    assert!(vanished_during_add(
        "git add: error: open(\"temp\"): No such file or directory\nfatal: adding files failed"
    ));
    for message in [
        "git add: fatal: unable to stat 'locked': Permission denied",
        "git add: fatal: Unable to create 'index.lock': File exists",
        "git ls-files: fatal: unable to stat 'temp': No such file or directory",
        "Snapshot took longer than 30s",
    ] {
        assert!(!vanished_during_add(message));
    }
}
