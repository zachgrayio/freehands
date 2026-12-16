//! Exact snapshots. Read in bounded batches on one process-wide I/O pool;
//! apply budgets in walk order, independent of worker completion order.
use rayon::prelude::*;
use std::{
    collections::BTreeMap,
    io::Read,
    path::Path,
    sync::{Arc, LazyLock},
};
use tokio_util::sync::CancellationToken;

// Arc<String> moves the read buffer directly into shared ownership. Only
// snapshots alive at the same time can keep an old version resident.
/// Bounded mapping from workspace-relative path to shared file contents.
pub type Snapshot = BTreeMap<String, Arc<String>>;
const FILE_BYTES: usize = 512 << 10;
const TOTAL: usize = 64 << 20;
const FILES: usize = 30_000;
static READERS: LazyLock<Option<rayon::ThreadPool>> = LazyLock::new(|| {
    let n = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    rayon::ThreadPoolBuilder::new()
        .num_threads(n)
        .thread_name(|i| format!("workspace-{i}"))
        .build()
        .ok()
});

fn skipped(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(".git" | "target" | "node_modules" | ".venv" | "__pycache__" | ".cache")
    )
}

pub(crate) fn relevant(dir: &Path, path: &Path) -> bool {
    path.strip_prefix(dir)
        .is_ok_and(|rel| !rel.iter().any(skipped))
}

fn walk(dir: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    ignore::WalkBuilder::new(dir)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| !skipped(e.file_name()))
        .build()
        .flatten()
}

pub(crate) fn watch(w: &mut notify::RecommendedWatcher, dir: &Path) -> notify::Result<()> {
    use notify::{RecursiveMode, Watcher};
    // Inotify allocates a watch per directory. Don't register ignored build
    // trees, and bound the cost even when the system watch limit is high.
    #[cfg(target_os = "linux")]
    for entry in walk(dir)
        .filter(|e| e.file_type().is_some_and(|f| f.is_dir()))
        .take(2048)
    {
        w.watch(entry.path(), RecursiveMode::NonRecursive)?;
    }
    #[cfg(not(target_os = "linux"))]
    w.watch(dir, RecursiveMode::Recursive)?;
    Ok(())
}

fn candidates(dir: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    walk(dir).filter(|e| e.file_type().is_some_and(|f| f.is_file()))
}
fn key(dir: &Path, path: &Path) -> Option<String> {
    Some(
        path.strip_prefix(dir)
            .ok()?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/"),
    )
}
/// Return sorted workspace-relative paths under `dir`, stopping early on cancellation.
pub fn files(dir: &Path, stop: &CancellationToken) -> Vec<String> {
    let mut names: Vec<_> = candidates(dir)
        .take_while(|_| !stop.is_cancelled())
        .filter_map(|e| key(dir, e.path()))
        .take(FILES)
        .collect();
    names.sort_unstable();
    names
}
/// Capture a full bounded text snapshot of `dir`.
pub fn snapshot(dir: &Path) -> Snapshot {
    scan(dir, &CancellationToken::new())
}
/// Capture a bounded text snapshot of `dir`, stopping early if `stop` is cancelled.
pub fn scan(dir: &Path, stop: &CancellationToken) -> Snapshot {
    rescan(dir, stop, None)
}

/// A prior version is a source of storage only, never evidence of freshness.
pub fn rescan(dir: &Path, stop: &CancellationToken, previous: Option<&Snapshot>) -> Snapshot {
    let read = |entry: &ignore::DirEntry| -> Option<_> {
        if stop.is_cancelled() || entry.metadata().ok()?.len() > FILE_BYTES as u64 {
            return None;
        }
        let path = entry.path();
        let f = std::fs::File::open(path).ok()?;
        let meta = f.metadata().ok()?;
        if !meta.is_file() || meta.len() > FILE_BYTES as u64 {
            return None;
        }
        let mut s = String::with_capacity(meta.len() as usize);
        f.take(FILE_BYTES as u64 + 1).read_to_string(&mut s).ok()?;
        if s.len() > FILE_BYTES || s.contains('\0') {
            return None;
        }
        let name = key(dir, path)?;
        let body = match previous.and_then(|p| p.get(&name)) {
            Some(old) if old.as_str() == s => Arc::clone(old),
            _ => Arc::new(s),
        };
        Some((name, body))
    };
    let mut bytes = 0;
    let mut out = Snapshot::new();
    let mut paths = candidates(dir).take_while(|_| !stop.is_cancelled());
    let mut batch = Vec::with_capacity(32);
    let mut entries = Vec::new();
    loop {
        batch.clear();
        batch.extend(paths.by_ref().take(32));
        if batch.is_empty() {
            break;
        }
        if let Some(pool) = &*READERS {
            pool.install(|| batch.par_iter().map(read).collect_into_vec(&mut entries));
        } else {
            entries.extend(batch.iter().map(read));
        }
        for (path, s) in entries.drain(..).flatten() {
            bytes += s.len();
            if bytes > TOTAL || stop.is_cancelled() {
                return out;
            }
            out.insert(path, s);
            if out.len() == FILES {
                return out;
            }
        }
    }
    out
}
