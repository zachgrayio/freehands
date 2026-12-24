//! Workspace-local files only. Keep path checks and bounded reads common to
//! inline images and explicit previews, including images inside a document.
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

pub(super) fn resolve(root: &Path, base: &Path, link: &str) -> Option<PathBuf> {
    // URL joining handles % escapes, fragments and relative document links.
    // Never accept a remote file authority, drive-relative path or NTFS stream.
    if link.starts_with("//") || link.starts_with("\\\\") {
        return None;
    }
    let path = if Path::new(link).is_absolute() {
        PathBuf::from(link.split(['?', '#']).next()?)
    } else {
        if link.contains(':') || link.starts_with(['/', '\\']) {
            return None;
        }
        let url = reqwest::Url::from_directory_path(root.join(base))
            .ok()?
            .join(link)
            .ok()?;
        if url.host().is_some() {
            return None;
        }
        url.to_file_path().ok()?
    };
    let name = path.strip_prefix(root).ok()?;
    if name
        .to_str()?
        .chars()
        .any(|ch| ch == ':' || ch.is_control())
        || !name
            .components()
            .all(|p| matches!(p, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(name.to_owned())
}

pub(super) fn read_file(root: &Path, name: &Path, limit: u64) -> Option<Vec<u8>> {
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        // Don't wait for a writer if a FIFO replaces the file before open.
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(file).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit as usize).then_some(bytes)
}
