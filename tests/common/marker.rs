use notify::{RecursiveMode, Watcher};
use std::path::Path;
use tokio::sync::watch;

// Reuse one OS watch across barriers. Creating a new inotify instance for
// every peer and marker can exhaust the per-user quota before teardown runs.
pub(crate) struct Markers {
    _watcher: Box<dyn Send + Sync>,
    changes: watch::Receiver<notify::Result<()>>,
}

impl Markers {
    pub(crate) fn new(dir: &Path) -> anyhow::Result<Self> {
        let (tx, changes) = watch::channel(Ok(()));
        let send = move |event: notify::Result<notify::Event>| {
            let _ = tx.send(event.map(|_| ()));
        };
        let mut watcher = notify::recommended_watcher(send.clone())?;
        // A busy Linux workstation can share its watch quota with several builds.
        let watcher: Box<dyn Send + Sync> = match watcher.watch(dir, RecursiveMode::NonRecursive) {
            Ok(()) => Box::new(watcher),
            Err(e) if matches!(e.kind, notify::ErrorKind::MaxFilesWatch) => {
                let config = notify::Config::default()
                    .with_poll_interval(std::time::Duration::from_millis(50));
                let mut fallback = notify::PollWatcher::new(send, config)?;
                fallback.watch(dir, RecursiveMode::NonRecursive)?;
                Box::new(fallback)
            }
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            _watcher: watcher,
            changes,
        })
    }

    // Subscribe before checking the predicate. Events are hints and can coalesce.
    pub(crate) async fn wait(&self, path: &Path) -> anyhow::Result<()> {
        let mut changes = self.changes.clone();
        while !path.try_exists()? {
            changes.changed().await?;
            if let Err(error) = &*changes.borrow_and_update() {
                anyhow::bail!("watching {}: {error}", path.display());
            }
        }
        Ok(())
    }
}

#[allow(dead_code)] // ACP and protocol use one-shot waits; peer stress reuses Markers.
pub(crate) async fn wait_for_file(path: &Path) -> anyhow::Result<()> {
    if path.try_exists()? {
        return Ok(());
    }
    Markers::new(path.parent().expect("fixture directory"))?
        .wait(path)
        .await
}
