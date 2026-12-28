use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use tokio::sync::watch;

// Reuse one OS watch across barriers. Creating a new inotify instance for
// every peer and marker can exhaust the per-user quota before teardown runs.
pub(crate) struct Markers {
    _watcher: RecommendedWatcher,
    changes: watch::Receiver<notify::Result<()>>,
}

impl Markers {
    pub(crate) fn new(dir: &Path) -> anyhow::Result<Self> {
        let (tx, changes) = watch::channel(Ok(()));
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<_>| {
            let _ = tx.send(event.map(|_| ()));
        })?;
        watcher.watch(dir, RecursiveMode::NonRecursive)?;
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
