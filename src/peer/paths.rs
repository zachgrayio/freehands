//! Comparison keys, not paths to open. Keep original spellings for display.
use anyhow::{Result, ensure};
use std::{io::ErrorKind, path::Path};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Paths(Vec<Vec<u8>>);

impl Paths {
    pub fn normalize(root: &Path, fold_case: bool, names: &[&str]) -> Result<Self> {
        Self::keys_for(root, fold_case, names, false)
    }

    // A Git diff names the link entry itself, never its referent. After
    // creation, match it to the declared path without relaxing admission.
    pub(crate) fn observed(root: &Path, fold_case: bool, names: &[&str]) -> Result<Self> {
        Self::keys_for(root, fold_case, names, true)
    }

    fn keys_for(root: &Path, fold_case: bool, names: &[&str], observed: bool) -> Result<Self> {
        let mut keys = Vec::with_capacity(names.len());
        for name in names {
            let name = name.trim().replace('\\', "/");
            ensure!(
                !name.is_empty() && !name.contains('\0'),
                "Invalid editing path"
            );
            ensure!(
                !name.starts_with('/')
                    && !name.as_bytes().get(1..3).is_some_and(|s| s == b":/")
                    && (!cfg!(windows) || !name.contains(':')),
                "Expected a workspace-relative path"
            );
            let mut path = root.to_owned();
            let mut parts = Vec::new();
            let mut components = name.split('/').peekable();
            while let Some(part) = components.next() {
                match part {
                    "." | "" => continue,
                    ".." => {
                        ensure!(
                            parts.pop().is_some(),
                            "Editing path escapes the workspace: {name:?}"
                        );
                        path.pop();
                    }
                    _ => {
                        // Do not collapse `link/..` through an unresolved symlink.
                        path.push(part);
                        match path.symlink_metadata() {
                            Ok(m) => ensure!(
                                !is_alias(&path, &m)
                                    || (observed && m.is_symlink() && components.peek().is_none()),
                                "Ambiguous editing path: {name}"
                            ),
                            Err(e) if e.kind() == ErrorKind::NotFound => (),
                            Err(e) => return Err(e.into()),
                        }
                        if cfg!(windows) {
                            ensure!(
                                !part.ends_with([' ', '.'])
                                    && !part.match_indices('~').any(|(i, _)| part[i + 1..]
                                        .starts_with(|c: char| c.is_ascii_digit())),
                                "Ambiguous Windows path"
                            );
                        }
                        parts.push(part);
                    }
                }
            }
            if parts.is_empty() {
                keys.push(b".".to_vec());
            } else {
                let key = parts.join("\0");
                keys.push(if fold_case { key.to_lowercase() } else { key }.into_bytes());
            }
        }
        if keys.iter().any(|k| k == b".") {
            return Ok(Self::workspace());
        }
        keys.sort_unstable();
        // A subtree is contiguous because its NUL separator sorts before
        // every valid filename byte, including '-' and '.'.
        keys.dedup_by(|child, parent| covers(parent, child));
        Ok(Self(keys))
    }

    // The leading workspace key fences older clients too. The second key
    // is impossible to spell as a normalized path and marks a shared read.
    pub fn reader() -> Self {
        Self(vec![b".".to_vec(), b".\0read".to_vec()])
    }
    pub fn is_reader(&self) -> bool {
        self.keys().eq([b".".as_slice(), b".\0read"])
    }
    pub fn workspace() -> Self {
        Self(vec![b".".to_vec()])
    }
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        self.0.iter().map(Vec::as_slice)
    }

    pub fn overlaps<'a>(&self, other: impl Iterator<Item = &'a [u8]>) -> bool {
        let mut left = self.keys().peekable();
        let mut right = other.peekable();
        while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
            if covers(a, b) || covers(b, a) {
                return true;
            }
            if a < b {
                left.next();
            } else {
                right.next();
            }
        }
        false
    }
}

fn covers(parent: &[u8], child: &[u8]) -> bool {
    parent == b"."
        || parent == child
        || child
            .strip_prefix(parent)
            .is_some_and(|tail| tail.starts_with(&[0]))
}

#[cfg(windows)]
fn is_alias(path: &Path, m: &std::fs::Metadata) -> bool {
    use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW},
    };
    if m.file_attributes() & 0x400 == 0 {
        return false;
    }
    let name = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    // SAFETY: terminated path and writable result. Always close a valid
    // enumeration handle. Only name-surrogate tags redirect path lookup.
    unsafe {
        let mut data = WIN32_FIND_DATAW::default();
        let handle = FindFirstFileW(name.as_ptr(), &mut data);
        if handle == INVALID_HANDLE_VALUE {
            return true;
        }
        FindClose(handle);
        data.dwReserved0 & 0x2000_0000 != 0
    }
}
#[cfg(not(windows))]
fn is_alias(_path: &Path, m: &std::fs::Metadata) -> bool {
    m.is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subtrees_and_siblings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = |names: &[&str]| Paths::normalize(dir.path(), true, names);
        let a = paths(&[
            "./foo/",
            "foo/bar/baz.md",
            "foo.rs",
            "foo-bar",
            "src/dir/../AUTH/",
        ])?;
        assert_eq!(
            a.keys().collect::<Vec<_>>(),
            [b"foo".as_slice(), b"foo-bar", b"foo.rs", b"src\0auth"]
        );
        for child in [
            "foo/bar/baz.md",
            r"src\Auth\mod.rs",
            "src/",
            "./",
            "foo-bar/b",
        ] {
            let b = paths(&[child])?;
            assert!(a.overlaps(b.keys()) && b.overlaps(a.keys()));
        }
        for other in ["src/authentication.rs", "src/Auth.rs", "foo-b", "foo.md"] {
            assert!(!a.overlaps(paths(&[other])?.keys()));
        }
        assert_eq!(paths(&["-leading", ".", "x"])?, Paths::workspace());
        assert!(paths(&[".", "../outside"]).is_err());
        assert!(paths(&["C:/outside"]).is_err());
        #[cfg(windows)]
        assert!(paths(&["A~B~1.TXT"]).is_err());
        assert!(paths(&["x\0y"]).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unresolved_aliases_are_not_disjoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::os::unix::fs::symlink("missing", dir.path().join("alias"))?;
        assert!(Paths::normalize(dir.path(), false, &["alias/../x"]).is_err());
        assert!(Paths::normalize(dir.path(), false, &["alias"]).is_err());
        assert!(Paths::observed(dir.path(), false, &["alias"]).is_ok());
        assert!(Paths::observed(dir.path(), false, &["alias/../x"]).is_err());
        assert!(Paths::observed(dir.path(), false, &["alias/child"]).is_err());
        Ok(())
    }
}
