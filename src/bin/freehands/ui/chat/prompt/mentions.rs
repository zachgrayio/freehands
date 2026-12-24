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

/// Scan at startup and after turns. While the user is completing a path,
/// refresh immediately if stale, then at most once every two seconds. A
/// select! cancellation (e.g. a keystroke) must not restart an active walk.
#[derive(Default)]
pub struct FileIndex {
    previous: Option<(Instant, Arc<Files>)>,
    scan: Option<(DropGuard, JoinHandle<Arc<Files>>)>,
}

impl FileIndex {
    pub async fn changed(
        &mut self,
        root: &Path,
        mentioning: bool,
    ) -> Result<Arc<Files>, tokio::task::JoinError> {
        if self.scan.is_none()
            && let Some((next, _)) = &self.previous
        {
            if !mentioning {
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
        let files = result?;
        self.previous = Some((Instant::now() + Duration::from_secs(2), Arc::clone(&files)));
        Ok(files)
    }
}

/// The same bounded scan drives prompt completion and links in chat. Build
/// both lookups on the scan worker, never by probing files during a draw.
#[derive(Default)]
pub struct Files {
    pub root: PathBuf,
    prefix: String,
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

impl Files {
    pub fn new(root: &Path, paths: Vec<String>) -> Self {
        let mut files = Self {
            root: root.to_owned(),
            prefix: format!(
                "{}/",
                normalized(&root.to_string_lossy()).trim_end_matches('/')
            ),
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

    pub fn find(&self, token: &str) -> Option<usize> {
        let path = normalized(token);
        if !path.contains('/') {
            // Never guess between different files with the same basename.
            return self.names.get(path.as_ref()).copied().flatten();
        }
        let relative = path.strip_prefix(&self.prefix).unwrap_or(&path);
        self.paths.get(relative.trim_start_matches("./")).copied()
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
