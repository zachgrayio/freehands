//! Both filesystem indexes arrive sorted by display path. Keep that order
//! within each rank without allocating or sorting the full set of matches.
use std::{
    borrow::Cow,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use tokio::{task::JoinHandle, time::Instant};
use tokio_util::sync::{CancellationToken, DropGuard};

const MAX_UNCHANGED_POLLS: u8 = 15;

/// Scan at startup and after turns. While the user is completing a path,
/// refresh immediately if stale, then at most once every two seconds. A
/// select! cancellation (e.g. a keystroke) must not restart an active walk.
#[derive(Default)]
pub struct FileIndex {
    previous: Option<(Instant, Arc<Files>)>,
    scan: Option<(DropGuard, JoinHandle<Arc<Files>>)>,
    unchanged: u8,
}

impl FileIndex {
    pub async fn changed(
        &mut self,
        root: &Path,
        mentioning: bool,
    ) -> Result<Arc<Files>, tokio::task::JoinError> {
        if !mentioning {
            self.unchanged = 0;
        }
        if self.scan.is_none()
            && let Some((next, _)) = &self.previous
        {
            if !mentioning || self.unchanged >= MAX_UNCHANGED_POLLS {
                return std::future::pending().await;
            }
            tokio::time::sleep_until(*next).await;
        }
        let (_, job) = self.scan.get_or_insert_with(|| {
            let stop = CancellationToken::new().drop_guard();
            let worker = stop.token().clone();
            let root = root.to_owned();
            let previous = self.previous.as_ref().map(|(_, files)| Arc::clone(files));
            let job = tokio::task::spawn_blocking(move || {
                let paths = freehands::workspace::files(&root, &worker);
                if let Some(files) = previous
                    && files.root == root
                    && files.candidates.iter().map(|c| &c.path).eq(paths.iter())
                {
                    return files;
                }
                Arc::new(Files::new(&root, paths))
            });
            (stop, job)
        });
        let result = job.await;
        self.scan = None;
        let next = Instant::now() + Duration::from_secs(2);
        let files = match result {
            Ok(files) => files,
            Err(error) => {
                // Back off on panic so callers using non-fatal handling don't spin.
                if let Some((deadline, _)) = &mut self.previous {
                    *deadline = next;
                } else {
                    self.previous = Some((next, Arc::default()));
                }
                return Err(error);
            }
        };
        let same = self
            .previous
            .as_ref()
            .is_some_and(|(_, prev)| Arc::ptr_eq(prev, &files));
        self.unchanged = if same && mentioning {
            self.unchanged.saturating_add(1)
        } else {
            0
        };
        self.previous = Some((next, Arc::clone(&files)));
        Ok(files)
    }
}

/// The same bounded scan drives prompt completion and links in chat. Build
/// both lookups on the scan worker, never by probing files during a draw.
#[derive(Default)]
pub struct Files {
    pub root: PathBuf,
    prefix: String,
    canonical_prefix: Option<String>,
    candidates: Vec<Candidate>,
    paths: HashMap<String, usize>,
    names: HashMap<String, Option<usize>>,
}

fn normalized(text: &str) -> Cow<'_, str> {
    let mut name = if text.contains('\\') {
        Cow::Owned(text.replace('\\', "/"))
    } else {
        Cow::Borrowed(text)
    };
    if cfg!(windows) && name.bytes().any(|b| b.is_ascii_uppercase()) {
        name.to_mut().make_ascii_lowercase();
    }
    name
}

fn with_normalized<T>(text: &str, f: impl FnOnce(&str) -> T) -> T {
    let needs_slash = text.contains('\\');
    let needs_case = cfg!(windows) && text.bytes().any(|b| b.is_ascii_uppercase());
    if !needs_slash && !needs_case {
        return f(text);
    }
    if text.len() <= 256 && text.is_ascii() {
        let mut buf = [0u8; 256];
        for (dst, &src) in buf.iter_mut().zip(text.as_bytes()) {
            let b = if src == b'\\' { b'/' } else { src };
            *dst = if cfg!(windows) {
                b.to_ascii_lowercase()
            } else {
                b
            };
        }
        if let Ok(s) = std::str::from_utf8(&buf[..text.len()]) {
            return f(s);
        }
    }
    f(&normalized(text))
}

fn root_prefix(root: &Path) -> String {
    let raw = root.to_string_lossy();
    let norm = normalized(&raw);
    let stripped = if cfg!(windows) {
        norm.strip_prefix("//?/").unwrap_or(&norm)
    } else {
        &norm
    };
    format!("{}/", stripped.trim_end_matches('/'))
}

impl Files {
    pub fn new(root: &Path, paths: Vec<String>) -> Self {
        let prefix = root_prefix(root);
        let canonical_prefix = root
            .canonicalize()
            .ok()
            .map(|c| root_prefix(&c))
            .filter(|p| *p != prefix);
        let mut files = Self {
            root: root.to_owned(),
            prefix,
            canonical_prefix,
            ..Self::default()
        };
        for (id, path) in paths.into_iter().enumerate() {
            let key = normalized(&path);
            let name = key.rsplit('/').next().unwrap_or_default();
            files
                .names
                .entry(name.to_owned())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(id));
            files.paths.insert(key.into_owned(), id);
            files.candidates.push(path.into());
        }
        files
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn path(&self, id: usize) -> Option<&str> {
        self.candidates.get(id).map(|c| c.path.as_str())
    }

    pub fn find(&self, token: &str, allow_extensionless: bool) -> Option<usize> {
        if !allow_extensionless && !token.contains(['/', '\\', '.']) {
            return None;
        }
        with_normalized(token, |path| {
            let path = if cfg!(windows) {
                path.strip_prefix("//?/").unwrap_or(path)
            } else {
                path
            };
            if !path.contains('/') {
                // Never guess between different files with the same basename.
                return self.names.get(path).copied().flatten();
            }
            let relative = path
                .strip_prefix(&self.prefix)
                .or_else(|| {
                    self.canonical_prefix
                        .as_deref()
                        .and_then(|p| path.strip_prefix(p))
                })
                .unwrap_or(path);
            self.paths.get(relative.trim_start_matches("./")).copied()
        })
    }

    pub fn find_exact(&self, token: &str) -> Option<usize> {
        if token.contains(['/', '\\', '.']) {
            return self.find(token, true);
        }
        let id = self.find(token, true)?;
        let actual = self.path(id)?.rsplit('/').next()?;
        (actual == token).then_some(id)
    }

    pub(super) fn top(&self, query: &str) -> Vec<String> {
        top(&self.candidates, query)
    }
}

struct Candidate {
    path: String,
    folded: Option<String>,
    basename: usize,
}
impl From<String> for Candidate {
    fn from(path: String) -> Self {
        let folded = (!path.is_ascii() || path.bytes().any(|b| b.is_ascii_uppercase()))
            .then(|| path.to_lowercase());
        let basename = folded
            .as_ref()
            .unwrap_or(&path)
            .rfind('/')
            .map_or(0, |i| i + 1);
        Self {
            path,
            folded,
            basename,
        }
    }
}

fn top(paths: &[Candidate], query: &str) -> Vec<String> {
    let q = query.to_lowercase();
    let mut groups: [Vec<&str>; 4] = Default::default();
    for file in paths {
        let path = file.folded.as_ref().unwrap_or(&file.path);
        let name = &path[file.basename..];
        let rank = if name == q {
            0
        } else if name.starts_with(&q) {
            1
        } else if name.contains(&q) {
            2
        } else if path.contains(&q) {
            3
        } else {
            continue;
        };
        if groups[rank].len() < 20 {
            groups[rank].push(&file.path);
        }
        if groups[0].len() == 20 || (q.is_empty() && groups[1].len() == 20) {
            break;
        }
    }
    groups
        .into_iter()
        .flatten()
        .take(20)
        .map(|p| format!("@{p}"))
        .collect()
}
