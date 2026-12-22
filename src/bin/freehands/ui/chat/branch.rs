//! A checkout owns its own HEAD, including when .git is a worktree pointer.
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

pub(super) struct BranchWatch {
    root: PathBuf,
    _watcher: RecommendedWatcher,
    events: mpsc::Receiver<()>,
}

impl BranchWatch {
    fn start(root: &Path) -> Option<Self> {
        // Git renames HEAD.lock over HEAD. Watching the file itself would lose
        // the subscription on the first switch. Do not watch the object tree.
        let repo = git2::Repository::open(root).ok()?;
        let (tx, events) = mpsc::channel(1);
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if let Ok(event) = result
                    && !event.need_rescan()
                    && (matches!(event.kind, EventKind::Access(_))
                        || !event.paths.iter().any(|p| p.ends_with("HEAD")))
                {
                    return;
                }
                // Coalesce bursts. The UI reads the current branch, not event contents.
                let _ = tx.try_send(());
            })
            .ok()?;
        watcher
            .watch(repo.path(), RecursiveMode::NonRecursive)
            .ok()?;
        Some(Self {
            root: root.to_owned(),
            _watcher: watcher,
            events,
        })
    }

    pub(super) fn follow(slot: &mut Option<Self>, root: Option<&Path>) {
        if slot.as_ref().map(|w| w.root.as_path()) != root {
            *slot = root.and_then(Self::start);
        }
    }

    pub(super) async fn changed(slot: &mut Option<Self>) {
        let Some(watch) = slot else {
            return std::future::pending().await;
        };
        if watch.events.recv().await.is_none() {
            *slot = None;
        }
    }
}
