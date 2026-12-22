//! Coordinate file-backed roster initialization and teardown. This is
//! not the roster writer lock: members never hold it while using the roster.
use super::{Factory, Ipc, JOIN_TIMEOUT, Node, ServiceName};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    ops::Deref,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub(super) fn path(node: &Node<Ipc>, name: &ServiceName) -> PathBuf {
    let root = node.config().global.root_path();
    let key = Sha256::digest(name.as_str().as_bytes());
    // Never unlink the lock file: another process may already have it open.
    Path::new(root.as_str()).join(format!("roster-{key:x}.lock"))
}

// Pin the file identity for the lifetime of the ports. Reopening the path
// in Drop could fail (or open a replacement) during a home-directory move.
pub(super) struct Lifecycle(File);

impl Drop for Lifecycle {
    fn drop(&mut self) {
        // A concurrent fork may hold a duplicate until exec.
        #[cfg(unix)]
        let _ = self.0.unlock();
    }
}

impl Lifecycle {
    pub(super) fn new(path: &Path) -> Result<Self> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .context("Opening IPC lifecycle lock")?;
        Ok(Self(file))
    }

    pub(super) fn acquire(&self, start: Instant) -> Result<Opening<'_>> {
        loop {
            match self.0.try_lock() {
                Ok(()) => return Ok(Opening(&self.0)),
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
                Err(std::fs::TryLockError::WouldBlock) => (),
            }
            ensure!(
                start.elapsed() < JOIN_TIMEOUT,
                "IPC lifecycle lock timed out"
            );
            thread::sleep(
                (start.elapsed() / 4).clamp(Duration::from_millis(2), Duration::from_millis(50)),
            );
        }
    }

    // Independent owners close together, but exclude new openers. Wait on
    // the kernel rather than timing out and tearing down unlocked. This is
    // the dedicated owner thread; no other session dispatches work on it.
    pub(super) fn closing(&self) {
        self.close_with(|| self.0.lock_shared());
    }

    fn close_with(&self, mut shared: impl FnMut() -> std::io::Result<()>) {
        // A failed lock is not permission to destroy live backing files.
        // If shared locking fails, serialize this close with every other
        // owner instead. Keep the pinned handle through field destruction.
        let mut delay = Duration::from_millis(10);
        loop {
            match shared() {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if let Err(exclusive) = self.0.lock() {
                        if delay == Duration::from_millis(10) {
                            eprintln!("Waiting for IPC teardown lock: {e}; exclusive: {exclusive}");
                        }
                        thread::sleep(delay);
                        delay = (delay * 2).min(Duration::from_secs(1));
                    } else {
                        return;
                    }
                }
            }
        }
    }
}

pub(super) struct Opening<'a>(&'a File);
impl Drop for Opening<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            eprintln!("Cannot release IPC opening lock: {error}");
        }
    }
}

pub(super) struct Board {
    factory: Option<Factory>,
    lock: Lifecycle,
}

impl Board {
    pub(super) fn new(factory: Factory, lock: Lifecycle) -> Self {
        Self {
            factory: Some(factory),
            lock,
        }
    }
}

impl Deref for Board {
    type Target = Factory;

    fn deref(&self) -> &Factory {
        self.factory.as_ref().expect("factory exists until drop")
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        // The last factory removes the backing files. Keep a new opener out
        // through that removal. Cleanup must still run if the home is gone.
        self.lock.closing();
        drop(self.factory.take());
    }
}

#[cfg(test)]
mod tests {
    use super::super::{node, open};
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn failed_shared_close_still_excludes_reopen() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("ports.lock");
        let owner = Lifecycle::new(&path)?;
        owner.close_with(|| Err(std::io::ErrorKind::PermissionDenied.into()));
        assert!(crate::storage::try_lock(&path)?.is_none());
        drop(owner);
        assert!(crate::storage::try_lock(&path)?.is_some());
        Ok(())
    }

    #[test]
    fn teardown_can_overlap_but_reopen_waits_for_every_owner() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("ports.lock");
        let first = Lifecycle::new(&path)?;
        let second = Lifecycle::new(&path)?;
        first.closing();
        second.closing();
        assert!(crate::storage::try_lock(&path)?.is_none());
        drop(first);
        assert!(crate::storage::try_lock(&path)?.is_none());
        drop(second);
        let opener = Lifecycle::new(&path)?;
        let _opened = opener.acquire(Instant::now())?;
        Ok(())
    }

    #[test]
    fn last_close_races_reopen() -> Result<()> {
        let home = tempfile::tempdir()?;
        let name: ServiceName = "fh/1234567890abcdef/roster".try_into()?;
        let nodes = [node(home.path())?, node(home.path())?];
        let mut board = open(&nodes[0], &name)?;
        for i in 0..32 {
            let barrier = Barrier::new(2);
            let next = &nodes[(i + 1) % 2];
            board = thread::scope(|s| {
                let join = s.spawn(|| {
                    barrier.wait();
                    open(next, &name)
                });
                barrier.wait();
                drop(board);
                join.join().expect("roster opener")
            })?;
            let _writer = board.writer_builder().create()?;
        }
        Ok(())
    }
}
