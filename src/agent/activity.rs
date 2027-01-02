//! Opt-in local diagnostics, independent of snapshots and peer attribution.
//! The watcher sees unrelated processes too. Never turn its output into tool
//! results, edit claims or restore actions. Worker-supplied paths are data only.
use super::{Control, Event};
use crate::session::{EventLog, Session, undo::resolved};
use freehands_code_mode::WriteLog;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;
use std::{
    collections::VecDeque,
    env,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

const PATH_LIMIT: usize = 4096;
const BATCH_LIMIT: usize = 128;
const QUEUE_LIMIT: usize = 32;

#[derive(Default)]
pub(super) struct Activity {
    watch: Option<RecommendedWatcher>,
    pending: Arc<Mutex<Inbox>>,
    wake: Option<mpsc::Sender<()>>,
    writer: Option<tokio::task::JoinHandle<()>>,
    started: bool,
    pub(super) root: PathBuf,
}

#[derive(Default)]
struct Inbox {
    roots: Vec<PathBuf>,
    ready: VecDeque<Batch>,
    batch: Batch,
    summary: Summary,
}

#[derive(Default)]
struct Summary {
    names: Vec<String>,
    gap: bool,
}

#[derive(Default, serde::Serialize)]
struct Batch {
    paths: indexmap::IndexMap<String, &'static str>,
    incomplete: bool,
}

impl Inbox {
    // Never block a native callback on disk I/O. Only the small sample lives
    // until the next chat notice. Full batches drain even during a long tool.
    fn observe(
        &mut self,
        event: notify::Result<notify::Event>,
        wake: &mpsc::Sender<()>,
        cwd: &Path,
        session: &Path,
    ) {
        let Ok(e) = event else {
            self.batch.incomplete = true;
            return;
        };
        self.batch.incomplete |= e.need_rescan();
        let op = match e.kind {
            EventKind::Create(_) => "create",
            EventKind::Remove(_) => "delete",
            EventKind::Modify(notify::event::ModifyKind::Name(_)) => "rename",
            EventKind::Modify(_) => "update",
            EventKind::Access(_) => return,
            _ => {
                self.batch.incomplete = true;
                return;
            }
        };
        for p in &e.paths {
            if self.roots.contains(p) {
                // Directory mtime changes do not mean the watch was lost.
                self.batch.incomplete |= matches!(op, "delete" | "rename");
                continue;
            }
            if p.starts_with(cwd)
                || p.starts_with(session)
                || !self.roots.iter().any(|r| p.parent() == Some(r))
            {
                continue;
            }
            let Some(name) = p.to_str().filter(|s| s.len() <= PATH_LIMIT) else {
                self.batch.incomplete = true;
                continue;
            };
            if self.summary.names.len() < 4 && !self.summary.names.iter().any(|s| s == name) {
                self.summary.names.push(name.to_owned());
            }
            self.batch.paths.insert(name.to_owned(), op);
            if self.batch.paths.len() == BATCH_LIMIT {
                if self.ready.len() < QUEUE_LIMIT {
                    self.ready.push_back(std::mem::take(&mut self.batch));
                } else {
                    self.batch.paths.clear();
                    self.batch.incomplete = true;
                }
                let _ = wake.try_send(());
            }
        }
    }

    fn drain(&mut self) -> VecDeque<Batch> {
        let mut batches = std::mem::take(&mut self.ready);
        if self.batch.incomplete || !self.batch.paths.is_empty() {
            batches.push_back(std::mem::take(&mut self.batch));
        }
        self.summary.gap |= batches.iter().any(|b| b.incomplete);
        batches
    }
}

async fn persist(log: EventLog, pending: Arc<Mutex<Inbox>>, mut wake: mpsc::Receiver<()>) {
    // Coalesce wakeups, not records. Flush sparse notifications within 250ms
    // even between calls. Closing the last sender requests a final drain.
    let mut failed = false;
    loop {
        let closed = matches!(
            tokio::time::timeout(std::time::Duration::from_millis(250), wake.recv()).await,
            Ok(None)
        );
        let batches = pending.lock().expect("filesystem activity").drain();
        for mut batch in batches {
            batch.incomplete |= failed;
            failed = log
                .clone()
                .record(
                    "filesystem_activity",
                    Observed {
                        source: "observed",
                        batch,
                    },
                )
                .await
                .is_err();
            if failed {
                pending.lock().expect("filesystem activity").summary.gap = true;
            }
        }
        if closed {
            break;
        }
    }
}

#[derive(serde::Serialize)]
struct Observed {
    source: &'static str,
    #[serde(flatten)]
    batch: Batch,
}

fn directories(cwd: &Path) -> (Vec<PathBuf>, bool) {
    let mut dirs: Vec<_> = cwd
        .ancestors()
        .skip(1)
        .take(2)
        .map(Path::to_owned)
        .collect();
    let mut incomplete = false;
    if let Some(home) = env::home_dir() {
        dirs.push(home.clone());
        let config = home.join(".config");
        if config.is_dir() {
            dirs.push(config);
        }
    } else {
        incomplete = true;
    }
    if let Some(value) = env::var_os("FREEHANDS_WATCH_DIRS") {
        for path in env::split_paths(&value) {
            if dirs.len() >= 16 {
                incomplete = true;
                break;
            }
            if path.is_absolute() {
                dirs.push(path);
            } else {
                incomplete = true;
            }
        }
    }
    let mut roots = Vec::new();
    for d in dirs {
        let Ok(p) = resolved(&d) else {
            incomplete = true;
            continue;
        };
        if p.parent().is_none() || p.starts_with(cwd) || roots.contains(&p) {
            continue;
        }
        if p.to_str().is_none_or(|s| s.len() > PATH_LIMIT) || !p.is_dir() {
            incomplete = true;
            continue;
        }
        roots.push(p);
    }
    (roots, incomplete)
}

// Resolve leading ../ components lexically, only within the two adjacent
// levels. Reject traversal, device paths and symlink aliases before attaching.
fn sibling(cwd: &Path, file: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut parts = file.parent()?.components().peekable();
    let mut base = cwd;
    for _ in 0..2 {
        if parts.next_if_eq(&Component::ParentDir).is_none() {
            break;
        }
        base = base.parent()?;
    }
    base.parent()?;
    let mut dir = base.to_owned();
    for c in parts {
        let Component::Normal(name) = c else {
            return None;
        };
        dir.push(name);
    }
    (dir.as_os_str().len() <= PATH_LIMIT && !dir.starts_with(cwd)).then_some(dir)
}

impl Activity {
    pub(super) async fn start(&mut self, s: &Session, declared: &[String]) {
        if !self.started {
            self.open(s).await;
        }
        // Only explicit adjacent edit declarations, not paths guessed from
        // source or a worker reply. Never broaden an existing reservation.
        let mut dirs = Vec::new();
        let mut gap = false;
        for name in declared {
            if !Path::new(name).starts_with("..") {
                continue;
            }
            if dirs.len() == 16 {
                gap = true;
                break;
            }
            if let Some(dir) = sibling(&self.root, Path::new(name)) {
                dirs.push(dir);
            } else {
                gap = true;
            }
        }
        if dirs.is_empty() && !gap {
            return;
        }
        let Some(mut w) = self.watch.take() else {
            return;
        };
        let pending = self.pending.clone();
        let result = tokio::task::spawn_blocking(move || {
            let mut roots = pending.lock().expect("filesystem activity").roots.clone();
            for dir in dirs {
                if roots.contains(&dir) {
                    continue;
                }
                if roots.len() == 16
                    || resolved(&dir).ok().as_ref() != Some(&dir)
                    || !dir.is_dir()
                    || w.watch(&dir, RecursiveMode::NonRecursive).is_err()
                {
                    gap = true;
                } else {
                    roots.push(dir);
                }
            }
            (w, roots, gap)
        })
        .await;
        if let Ok((watch, roots, gap)) = result {
            self.watch = Some(watch);
            self.coverage(s, roots, gap).await;
        } else {
            self.coverage(s, Vec::new(), true).await;
        }
    }

    async fn open(&mut self, s: &Session) {
        self.started = true;
        let cwd = s.meta.cwd.clone();
        let session = s.dir.clone();
        let (wake, rx) = mpsc::channel(1);
        self.writer = Some(tokio::spawn(persist(
            s.event_log(),
            self.pending.clone(),
            rx,
        )));
        // Some backends release their handler on a different thread. Only
        // in-flight callbacks, not the handler lifetime, may delay shutdown.
        let weak = wake.downgrade();
        self.wake = Some(wake);
        let pending = self.pending.clone();
        let result = tokio::task::spawn_blocking(move || {
            let cwd = resolved(&cwd).ok()?;
            let session = resolved(&session).ok()?;
            let (dirs, mut incomplete) = directories(&cwd);
            let root = cwd.clone();
            let mut w = notify::recommended_watcher(move |event| {
                let Some(wake) = weak.upgrade() else { return };
                let mut inbox = pending.lock().expect("filesystem activity");
                inbox.observe(event, &wake, &cwd, &session);
            })
            .ok()?;
            let mut active = Vec::new();
            for dir in dirs {
                if w.watch(&dir, RecursiveMode::NonRecursive).is_ok() {
                    active.push(dir);
                } else {
                    incomplete = true;
                }
            }
            Some((w, active, incomplete, root))
        })
        .await
        .ok()
        .flatten();
        let mut roots = Vec::new();
        let mut incomplete = true;
        if let Some((w, dirs, gap, root)) = result {
            self.root = root;
            self.watch = Some(w);
            roots = dirs;
            incomplete = gap || roots.is_empty();
        }
        self.coverage(s, roots, incomplete).await;
    }

    async fn coverage(&mut self, s: &Session, roots: Vec<PathBuf>, incomplete: bool) {
        let data = json!({"directories":roots,"incomplete":incomplete});
        {
            let mut inbox = self.pending.lock().expect("filesystem activity");
            if !incomplete && roots == inbox.roots {
                return;
            }
            inbox.roots = roots;
            inbox.batch.incomplete |= incomplete;
        }
        if s.log("filesystem_coverage", data).await.is_err() {
            self.pending
                .lock()
                .expect("filesystem activity")
                .batch
                .incomplete = true;
        }
    }

    pub(super) async fn flush(&mut self, c: &Control, finish: bool) {
        if !self.started {
            return;
        }
        let mut failed = false;
        if finish {
            self.started = false;
            if let Some(w) = self.watch.take() {
                let _ = tokio::task::spawn_blocking(move || drop(w)).await;
            }
            self.wake.take();
            if let Some(writer) = self.writer.take() {
                failed = writer.await.is_err();
            }
        } else if let Some(wake) = &self.wake {
            let _ = wake.try_send(());
            failed = wake.is_closed();
        }
        let summary = {
            let mut inbox = self.pending.lock().expect("filesystem activity");
            inbox.summary.gap |= inbox.batch.incomplete;
            std::mem::take(&mut inbox.summary)
        };
        report(
            c,
            "Observed nearby (unattributed)",
            summary.names.iter(),
            summary.gap || failed,
        )
        .await;
    }
}

pub(super) async fn helper(
    s: &Session,
    c: &Control,
    root: &Path,
    output: &Path,
    tool: crate::shell::ToolMode,
    mut writes: WriteLog,
) {
    // Validate bounds even for third-party workers. Do not stat submitted paths.
    writes.truncated |= writes.paths.len() > 32;
    writes.paths.truncate(32);
    writes.paths.retain(|p| {
        let valid = p.len() <= PATH_LIMIT && !p.contains('\0') && Path::new(p).is_absolute();
        writes.truncated |= !valid;
        valid
    });
    let data = json!({"source":"helper", "output_file":output, "provider":tool,
        "paths":writes.paths,"incomplete":writes.truncated});
    let failed = s.log("filesystem_activity", data).await.is_err();
    report(
        c,
        "Helper wrote outside workspace",
        writes
            .paths
            .iter()
            .filter(|p| !Path::new(p).starts_with(root)),
        writes.truncated || failed,
    )
    .await;
}

async fn report<'a>(c: &Control, label: &str, paths: impl Iterator<Item = &'a String>, gap: bool) {
    if !c.has_display() {
        return;
    }
    let mut names = paths
        .take(4)
        .map(|p| format!("{:?}", p.chars().take(120).collect::<String>()))
        .collect::<Vec<_>>();
    if names.len() > 3 {
        names[3] = "…".into();
    }
    if gap {
        names.push("partial coverage".into());
    }
    if !names.is_empty() {
        c.emit(Event::Line(format!("{label}: {}", names.join(", "))))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, Flag, RemoveKind};

    #[test]
    fn declared_nearby_directories_stay_bounded() {
        let cwd = Path::new("base/a/b/repo");
        assert_eq!(
            sibling(cwd, Path::new("../../sibling/src/file")),
            Some(PathBuf::from("base/a/sibling/src"))
        );
        assert!(sibling(cwd, Path::new("../../../outside/file")).is_none());
        assert!(sibling(cwd, Path::new("../sibling/../../file")).is_none());
        assert!(sibling(cwd, Path::new("../repo/within")).is_none());
    }

    #[test]
    fn direct_children_only_bounded_and_unattributed() {
        let roots = [PathBuf::from("parent")];
        let cwd = roots[0].join("repo");
        let session = roots[0].join("session");
        let (wake, _rx) = mpsc::channel(1);
        let mut inbox = Inbox {
            roots: roots.to_vec(),
            ..Default::default()
        };
        let create = || notify::Event::new(EventKind::Create(CreateKind::File));
        for path in [&cwd, &session, &roots[0].join("nested/hidden")] {
            inbox.observe(Ok(create().add_path(path.clone())), &wake, &cwd, &session);
        }
        assert!(inbox.batch.paths.is_empty());
        let name = roots[0].join("visible");
        inbox.observe(Ok(create().add_path(name.clone())), &wake, &cwd, &session);
        let delete = notify::Event::new(EventKind::Remove(RemoveKind::File)).add_path(name);
        inbox.observe(Ok(delete), &wake, &cwd, &session);
        assert_eq!(inbox.batch.paths.len(), 1);
        assert_eq!(inbox.batch.paths[0], "delete");
        assert!(!inbox.batch.incomplete);
        inbox.observe(Ok(create().set_flag(Flag::Rescan)), &wake, &cwd, &session);
        assert!(inbox.batch.incomplete);
        inbox.batch.incomplete = false;
        for i in 0..BATCH_LIMIT {
            inbox.observe(
                Ok(create().add_path(roots[0].join(i.to_string()))),
                &wake,
                &cwd,
                &session,
            );
        }
        assert_eq!(inbox.ready.len(), 1);
        assert_eq!(inbox.batch.paths.len(), 1);
        assert!(!inbox.batch.incomplete);
        assert_eq!(inbox.summary.names.len(), 4);
        for i in 0..QUEUE_LIMIT * BATCH_LIMIT {
            inbox.observe(
                Ok(create().add_path(roots[0].join(format!("more{i}")))),
                &wake,
                &cwd,
                &session,
            );
        }
        assert_eq!(inbox.ready.len(), QUEUE_LIMIT);
        let batches = inbox.drain();
        assert!(batches.back().expect("gap marker").incomplete);
        assert!(inbox.summary.gap);
    }
}
