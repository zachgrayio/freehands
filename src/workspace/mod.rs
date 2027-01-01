//! Trust policy and shared workspace file access.
mod changes;
mod context;
mod delete;
pub use delete::Deletion;
mod scan;
pub mod worktree;
use crate::{config, configure};
use anyhow::Result;
pub use changes::{Changes, changes, compare, git_diff};
pub use context::Context;
pub use scan::{Snapshot, files, rescan, scan, snapshot};
pub(crate) use scan::{relevant, watch};
use serde_json::json;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

/// Resolve the project root for `cwd` by locating the nearest `.git` ancestor.
pub fn root(cwd: &Path) -> PathBuf {
    let cwd = crate::session::undo::resolved(cwd).unwrap_or_else(|_| cwd.to_owned());
    cwd.ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(&cwd)
        .into()
}
/// Saved trust decision for an exact workspace root.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Trust {
    /// Allow workspace instructions.
    Trusted,
    /// Ignore workspace instructions.
    Untrusted,
}
/// One initialization snapshot. Do not retain trust or configuration across sessions.
pub struct Project {
    /// Resolved project root directory.
    pub root: PathBuf,
    /// Saved trust decision for `root`, or `None` if undecided.
    pub trusted: Option<bool>,
    pub(crate) servers: Vec<String>,
}
impl Project {
    /// Save a decision for the exact root shown in the prompt.
    pub fn decide(&mut self, home: &Path, cwd: &Path, on: bool) -> Result<()> {
        anyhow::ensure!(root(cwd) == self.root, "Workspace root changed");
        save_trust(home, &self.root, on)?;
        self.trusted = Some(on);
        Ok(())
    }
    /// Inspect saved trust and MCP server configuration for `cwd`.
    pub fn new(cwd: &Path, settings: &serde_json::Value) -> Self {
        let root = root(cwd);
        let trusted = <Trust as serde::Deserialize>::deserialize(
            &settings["projects"][root.to_string_lossy().as_ref()],
        )
        .ok()
        .map(|t| matches!(t, Trust::Trusted));
        let servers = settings["mcp_servers"]
            .as_object()
            .map(|s| s.keys().cloned().collect())
            .unwrap_or_default();
        Self {
            root,
            trusted,
            servers,
        }
    }
}
/// Look up the saved trust state for `cwd`'s project root.
pub fn trust(home: &Path, cwd: &Path) -> Result<Option<bool>> {
    Ok(Project::new(cwd, &config(home)?).trusted)
}
/// Persist the trust decision for `cwd`'s project root.
pub fn set_trust(home: &Path, cwd: &Path, on: bool) -> Result<()> {
    save_trust(home, &root(cwd), on)
}
fn save_trust(home: &Path, project: &Path, on: bool) -> Result<()> {
    configure(home, |v| {
        v["projects"][project.to_string_lossy().as_ref()] =
            json!(if on { "trusted" } else { "untrusted" })
    })
}

/// Read a bounded regular file beneath the workspace, rejecting symlink components.
pub fn read_file(root: &Path, name: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::path::Component;
    let root = root.canonicalize().ok()?;
    let mut file = root.clone();
    for part in name.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) => file.push(name),
            _ => return None,
        }
        if file.symlink_metadata().ok()?.is_symlink() {
            return None;
        }
    }
    let file = file.canonicalize().ok()?;
    if !file.starts_with(root) || !file.is_file() {
        return None;
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        // Don't wait for a writer if a FIFO replaces the file before open.
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(file).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.is_symlink() || metadata.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn read(path: &Path, limit: u64) -> Option<String> {
    let mut text = String::new();
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let f = fs::File::open(path).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    f.take(limit).read_to_string(&mut text).ok()?;
    Some(text)
}
