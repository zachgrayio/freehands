//! Temporary bridge from the Rust CLI's old default home. Remove this module
//! and its on_start call together. No legacy reads on the normal session path.
use super::{Action, Cli};
use anyhow::{Context, Result, ensure};
use freehands::session::Meta;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

pub(super) fn on_start(cli: &Cli) -> Result<()> {
    if cli.home.is_some()
        || !matches!(
            cli.command,
            None | Some(Action::Tui | Action::Acp | Action::Sessions(_))
        )
    {
        return Ok(());
    }
    let user = std::env::home_dir().context("No home directory")?;
    if let Err(e) = import(&user.join(".freehand"), &user.join(".freehands")) {
        // A broken legacy profile must not make a fresh install unusable.
        eprintln!("Freehands: legacy import incomplete; will retry next launch: {e:#}");
    }
    Ok(())
}

fn import(old: &Path, home: &Path) -> Result<()> {
    let done = home.join(".imported-rust-v1");
    let source = old.join("sessions");
    if done.try_exists()? || !source.try_exists()? {
        return Ok(());
    }
    ensure!(
        old.symlink_metadata()?.is_dir() && source.symlink_metadata()?.is_dir(),
        "Invalid legacy session directory"
    );
    fs::create_dir_all(home)?;
    // Two terminals starting together must not see a half-copied session.
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join(".import-rust.lock"))?;
    lock.lock()?;
    let _import = ImportLock(lock);
    if done.try_exists()? {
        return Ok(());
    }
    let mut groups = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let dir = entry.path();
        if !entry.file_type()?.is_dir()
            || home.join("sessions").join(entry.file_name()).try_exists()?
        {
            continue;
        }
        // Python uses timestamp IDs and a different session.json schema. Never
        // infer Rust format from a shared filename or transcript alone.
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if entry.file_name() != id.to_string().as_str()
            || !dir
                .join("session.json")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            continue;
        }
        let Ok(m) = serde_json::from_slice::<Meta>(&fs::read(dir.join("session.json"))?) else {
            continue;
        };
        if m.id == id.to_string() && m.cwd.is_absolute() {
            groups.entry(m.cwd).or_default().push(dir);
        }
    }
    let mut complete = true;
    for (cwd, dirs) in groups {
        if let Err(e) = checkout(old, home, &cwd, &dirs) {
            eprintln!(
                "Freehands: deferred import for {}: {e:#}. Will retry next launch.",
                cwd.display()
            );
            complete = false;
        }
    }
    if complete {
        freehands::atomic(&done, &true)?;
    }
    Ok(())
}

// Only recognize this project's specific sibling rename, never guess a new
// working directory for other users' missing projects or transfer folder trust.
fn relocated(old: &Path) -> Result<PathBuf> {
    if old.ends_with("freehand_rust") && !old.try_exists()? {
        let new = old.with_file_name("freehands");
        if new.join(".git").exists() && new.join("src/bin/freehands/main.rs").is_file() {
            return Ok(new);
        }
    }
    Ok(old.to_owned())
}

fn checkout(old: &Path, home: &Path, cwd: &Path, dirs: &[PathBuf]) -> Result<()> {
    let root = relocated(cwd)?;
    let stage = tempfile::tempdir_in(home)?;
    let mut locks = Vec::new();
    let mut shared = Vec::new();
    for dir in dirs {
        locks.push(hold(&dir.join("session.lock")).context("Close the old Rust sessions first")?);
        let dst = stage
            .path()
            .join(dir.file_name().context("Missing session ID")?);
        copy_tree(dir, &dst)?;
        let path = dst.join("session.json");
        let mut meta: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        ensure!(
            meta["cwd"] == serde_json::to_value(cwd)?,
            "Session moved during import"
        );
        if root != cwd {
            meta["cwd"] = serde_json::to_value(&root)?;
            freehands::atomic(&path, &meta)?;
        }
        let own = dst.join("snapshots.git");
        if own.join("HEAD").is_file() {
            if root != cwd {
                rebind(&own, &root)?;
            }
        } else if dst.join("snapshots.json").is_file() {
            shared.push(own);
        }
    }
    // Publish dependencies before metadata. If interrupted, skip destinations
    // already present on retry; never replace live data or merge Git indexes.
    if !shared.is_empty() {
        snapshots(old, home, cwd, &root, stage.path(), &shared)?;
    }
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions)?;
    for dir in dirs {
        let id = dir.file_name().context("Missing session ID")?;
        let dest = sessions.join(id);
        if !dest.try_exists()? {
            fs::rename(stage.path().join(id), dest)?;
        }
    }
    Ok(())
}

// Explicit release matters for repeated imports: a concurrent fork can keep
// the same file description alive after the parent closes its copy.
struct ImportLock(fs::File);
impl Drop for ImportLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn hold(path: &Path) -> Result<ImportLock> {
    ensure!(path.symlink_metadata()?.is_file(), "Invalid legacy lock");
    let file = fs::File::options().read(true).write(true).open(path)?;
    file.try_lock()?;
    Ok(ImportLock(file))
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    ensure!(src.symlink_metadata()?.is_dir(), "Invalid source directory");
    fs::create_dir(dst)?;
    for item in fs::read_dir(src)? {
        let item = item?;
        let ty = item.file_type()?;
        let to = dst.join(item.file_name());
        if ty.is_dir() {
            copy_tree(&item.path(), &to)?;
        } else if ty.is_file()
            && item.file_name() != "session.lock"
            && item.file_name() != "freehand.lock"
        {
            fs::copy(item.path(), to)?;
        }
    }
    Ok(())
}

fn snapshot_dir(home: &Path, root: &Path) -> Result<PathBuf> {
    let name = root
        .file_name()
        .context("No checkout name")?
        .to_string_lossy();
    let hash = format!(
        "{:x}",
        Sha256::digest(root.to_str().context("Invalid checkout path")?)
    );
    Ok(home
        .join("snapshots")
        .join(format!("{name}-{}", &hash[..16])))
}

fn snapshots(
    old: &Path,
    home: &Path,
    cwd: &Path,
    root: &Path,
    stage: &Path,
    shared: &[PathBuf],
) -> Result<()> {
    let src = snapshot_dir(old, cwd)?;
    let dst = snapshot_dir(home, root)?;
    if !src.try_exists()? {
        return Ok(());
    }
    ensure!(
        old.join("snapshots").symlink_metadata()?.is_dir() && src.symlink_metadata()?.is_dir(),
        "Invalid snapshot directory"
    );
    let _lock = hold(&src.join("freehand.lock"))?;
    // A deferred checkout may already have new checkpoints. Use the existing
    // per-session store format instead of overwriting the new shared index.
    if dst.try_exists()? {
        for private in shared {
            copy_tree(&src, private)?;
            if cwd != root {
                rebind(private, root)?;
            }
        }
        return Ok(());
    }
    let temp = stage.join("snapshots");
    copy_tree(&src, &temp)?;
    if cwd != root {
        rebind(&temp, root)?;
    }
    fs::create_dir_all(home.join("snapshots"))?;
    fs::rename(temp, dst)?;
    Ok(())
}

fn rebind(store: &Path, root: &Path) -> Result<()> {
    let path = root.to_str().context("Invalid checkout path")?;
    ensure!(!path.contains(['\n', '\r']), "Invalid checkout path");
    fs::write(store.join("workdir"), format!("{path}\n"))?;
    let path = path.replace(std::path::MAIN_SEPARATOR, "/");
    git2::Config::open(&store.join("config"))?.set_str("core.worktree", &path)?;
    let alt = store.join("objects/info/alternates");
    if alt.try_exists()? {
        let project = git2::Repository::open(root)?;
        let objects = project.commondir().join("objects");
        let path = objects
            .to_str()
            .context("Invalid Git object path")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(!path.contains(['\n', '\r']), "Invalid Git object path");
        fs::write(alt, format!("{path}\n"))?;
    }
    Ok(())
}
