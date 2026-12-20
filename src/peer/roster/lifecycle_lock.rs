//! Coordinate Windows file-backed roster initialization and teardown. This is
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

pub(super) fn acquire(path: &Path, start: Instant) -> Result<File> {
    lock(path, start, false)
}

// Last-close must exclude open, but independent sessions may close
// together. Serializing teardown behind every other exiting process can
// strand a retired instance's ports past its shutdown acknowledgement.
pub(super) fn closing(path: &Path) -> Result<File> {
    lock(path, Instant::now(), true)
}

fn lock(path: &Path, start: Instant, shared: bool) -> Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .context("Opening Windows IPC lifecycle lock")?;
    loop {
        match if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        } {
            Ok(()) => return Ok(file),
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

pub(super) struct Board {
    factory: Option<Factory>,
    path: PathBuf,
}

impl Board {
    pub(super) fn new(factory: Factory, path: PathBuf) -> Self {
        Self {
            factory: Some(factory),
            path,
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
        let _guard = acquire(&self.path, Instant::now());
        drop(self.factory.take());
    }
}

#[cfg(test)]
mod tests {
    use super::super::{node, open};
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn teardown_can_overlap_but_reopen_waits_for_every_owner() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("ports.lock");
        let first = closing(&path)?;
        let second = closing(&path)?;
        assert!(crate::storage::try_lock(&path)?.is_none());
        drop(first);
        assert!(crate::storage::try_lock(&path)?.is_none());
        drop(second);
        let _opened = acquire(&path, Instant::now())?;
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
