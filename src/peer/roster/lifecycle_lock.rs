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
    loop {
        if let Some(file) =
            crate::storage::try_lock(path).context("Locking Windows roster lifecycle")?
        {
            return Ok(file);
        }
        ensure!(
            start.elapsed() < JOIN_TIMEOUT,
            "Roster lifecycle lock timed out"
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
