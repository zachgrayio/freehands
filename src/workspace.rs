//! Trust policy and shared workspace file access.
mod changes;
mod context;
use crate::{config, configure};
use anyhow::Result;
pub use changes::{Changes, Snapshot, changes, compare, files, git_diff, scan, snapshot};
pub use context::Context;
use serde_json::json;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub fn root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(cwd)
        .into()
}
pub fn trust(home: &Path, cwd: &Path) -> Result<Option<bool>> {
    Ok(
        match config(home)?["projects"][root(cwd).to_string_lossy().as_ref()].as_str() {
            Some("trusted") => Some(true),
            Some("untrusted") => Some(false),
            _ => None,
        },
    )
}
pub fn set_trust(home: &Path, cwd: &Path, on: bool) -> Result<()> {
    configure(home, |v| {
        v["projects"][root(cwd).to_string_lossy().as_ref()] =
            json!(if on { "trusted" } else { "untrusted" })
    })
}

fn read(path: &Path, limit: u64) -> Option<String> {
    let mut text = String::new();
    let f = fs::File::open(path).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    f.take(limit).read_to_string(&mut text).ok()?;
    Some(text)
}
