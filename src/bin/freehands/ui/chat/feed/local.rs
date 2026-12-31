//! Workspace-local files only. Keep path checks and bounded reads common to
//! inline images and explicit previews, including images inside a document.
use std::path::{Component, Path, PathBuf};

fn percent_decode_utf8(input: &str) -> Option<String> {
    if !input.contains('%') {
        return Some(input.to_owned());
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = (*bytes.get(i + 1)? as char).to_digit(16)?;
            let lo = (*bytes.get(i + 2)? as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn strip_prefix_platform(path: &Path, root: &Path) -> Option<PathBuf> {
    #[cfg(not(windows))]
    {
        path.strip_prefix(root).ok().map(Path::to_path_buf)
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let drive = |prefix: Prefix<'_>| match prefix {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_lowercase()),
            _ => None,
        };
        let mut p = path.components();
        for r in root.components() {
            let c = p.next()?;
            let matched = match (r, c) {
                (Component::Prefix(rp), Component::Prefix(cp)) => {
                    if let (Some(rd), Some(cd)) = (drive(rp.kind()), drive(cp.kind())) {
                        rd == cd
                    } else {
                        rp == cp
                    }
                }
                (Component::Normal(rn), Component::Normal(cn)) => {
                    match (rn.to_str(), cn.to_str()) {
                        (Some(rs), Some(cs)) => rs.eq_ignore_ascii_case(cs),
                        _ => rn == cn,
                    }
                }
                _ => r == c,
            };
            if !matched {
                return None;
            }
        }
        Some(p.as_path().to_path_buf())
    }
}

fn strip_root(path: &Path, root: &Path) -> Option<PathBuf> {
    if let Some(rel) = strip_prefix_platform(path, root) {
        return Some(rel);
    }
    let canon = root.canonicalize().ok()?;
    strip_prefix_platform(path, &canon)
}

fn resolve_relative(base: &Path, link: &str) -> Option<PathBuf> {
    if link.contains(':') || link.starts_with(['/', '\\']) {
        return None;
    }
    let mut anchor = reqwest::Url::parse("file:///__root__").ok()?;
    {
        let mut segments = anchor.path_segments_mut().ok()?;
        for part in base.components() {
            match part {
                Component::CurDir => continue,
                Component::Normal(name) => {
                    segments.push(name.to_str()?);
                }
                _ => return None,
            }
        }
        segments.push("");
    }
    let url = anchor.join(link).ok()?;
    if url.scheme() != "file" || url.host().is_some() {
        return None;
    }
    let rest = url.path().strip_prefix("/__root__/")?;
    let mut out = PathBuf::new();
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        let decoded = percent_decode_utf8(segment)?;
        if decoded.is_empty()
            || decoded == "."
            || decoded == ".."
            || decoded
                .chars()
                .any(|ch| matches!(ch, '/' | '\\' | ':') || ch.is_control())
        {
            return None;
        }
        out.push(decoded);
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

pub(super) fn resolve(root: &Path, base: &Path, link: &str) -> Option<PathBuf> {
    // URL joining handles % escapes, fragments and relative document links.
    // Never accept a remote file authority, drive-relative path or NTFS stream.
    if link.starts_with("//") || link.starts_with("\\\\") {
        return None;
    }
    let name = if Path::new(link).is_absolute() {
        let raw = link.split(['?', '#']).next()?;
        let literal = strip_root(Path::new(raw), root);
        if let Some(rel) = literal
            && (!raw.contains('%') || root.join(&rel).exists())
        {
            rel
        } else if raw.contains('%') {
            let decoded = percent_decode_utf8(raw)?;
            strip_root(Path::new(&decoded), root)?
        } else {
            return None;
        }
    } else {
        resolve_relative(base, link)?
    };
    if name
        .to_str()?
        .chars()
        .any(|ch| ch == ':' || ch.is_control())
        || !name
            .components()
            .all(|p| matches!(p, Component::Normal(_) | Component::CurDir))
        || !name.components().any(|p| matches!(p, Component::Normal(_)))
    {
        return None;
    }
    Some(name)
}

pub(super) use freehands::workspace::read_file;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(unix)]
    #[test]
    fn resolve_accepts_canonical_absolute_path_under_symlinked_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        fs::create_dir_all(real.join("src")).expect("src");
        let file = real.join("src/main.rs");
        fs::write(&file, "fn main() {}\n").expect("write");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let canonical_file = file.canonicalize().expect("canonical");
        assert_eq!(
            resolve(&link, Path::new(""), canonical_file.to_str().expect("utf8")),
            Some(PathBuf::from("src/main.rs"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolve_handles_windows_case_and_verbatim_roots() {
        let lower = Path::new(r"c:\work tree");
        let verbatim = Path::new(r"\\?\C:\work tree");
        assert_eq!(
            resolve(lower, Path::new("docs"), "../src/main.rs"),
            Some(PathBuf::from("src/main.rs"))
        );
        assert_eq!(
            resolve(verbatim, Path::new("docs"), "guide.md"),
            Some(PathBuf::from("docs/guide.md"))
        );
        assert_eq!(
            resolve(lower, Path::new(""), r"C:\WORK TREE\src\main.rs"),
            Some(PathBuf::from("src/main.rs"))
        );
    }
}
