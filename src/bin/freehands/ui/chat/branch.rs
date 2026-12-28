//! A checkout owns its own HEAD, including when .git is a worktree pointer.
use notify::{Config, EventKind, PollWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

pub(super) struct BranchWatch {
    root: PathBuf,
    _watcher: Box<dyn Watcher + Send>,
    events: mpsc::Receiver<()>,
}

impl BranchWatch {
    fn start(root: &Path) -> Option<Self> {
        // Git renames HEAD.lock over HEAD. Watching the file itself would lose
        // the subscription on the first switch. Do not watch the object tree.
        let repo = git2::Repository::open(root).ok()?;
        let (tx, events) = mpsc::channel(1);
        let signal = move |result: notify::Result<notify::Event>| {
            if let Ok(event) = result
                && !event.need_rescan()
                && (matches!(event.kind, EventKind::Access(_))
                    || !event.paths.iter().any(|p| p.ends_with("HEAD")))
            {
                return;
            }
            // Coalesce bursts. The UI reads the current branch, not event contents.
            let _ = tx.try_send(());
        };
        let native = notify::recommended_watcher(signal.clone()).and_then(|mut watcher| {
            watcher.watch(repo.path(), RecursiveMode::NonRecursive)?;
            Ok(watcher)
        });
        let watcher: Box<dyn Watcher + Send> = match native {
            Ok(watcher) => Box::new(watcher),
            Err(_) => {
                // Like the Blood host, keep the footer live when the kernel's
                // shared watch quota is full. Poll only this checkout's HEAD;
                // equal-length branch names can change within one clock tick.
                let config = Config::default()
                    .with_compare_contents(true)
                    .with_poll_interval(std::time::Duration::from_secs(1));
                let mut watcher = PollWatcher::new(signal, config).ok()?;
                watcher
                    .watch(&repo.path().join("HEAD"), RecursiveMode::NonRecursive)
                    .ok()?;
                Box::new(watcher)
            }
        };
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
