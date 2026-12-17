//! Tokio side: no transport loans or interprocess writer guards. An immutable
//! observation belongs to one model request, not to one claim attempt.
use super::{Command, Decision, Duration, FsPath, Paths, Uuid, Watermark, Worker, watch};
use anyhow::{Context, Result, ensure};
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;

const SETTLE: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(50);

// Drop the unique receiver before waking the owner. Closing it is the
// retirement request; even a completely full command queue cannot lose it.
struct WakeOnDetach(std::sync::Weak<super::Driver>);
impl Drop for WakeOnDetach {
    fn drop(&mut self) {
        if let Some(driver) = self.0.upgrade() {
            let _ = driver.notifier.notify();
        }
    }
}

pub(in crate::peer) struct PeerHandle {
    updates: watch::Receiver<u64>,
    _detach: WakeOnDetach,
    worker: Worker,
    sid: Uuid,
    next: u64,
}

impl Worker {
    pub(super) async fn join(&self, root: &FsPath, sid: Uuid) -> Result<PeerHandle> {
        let detach = WakeOnDetach(std::sync::Arc::downgrade(&self.0));
        let updates = self
            .request(|r| Command::Join(root.to_owned(), sid, r))
            .await?;
        Ok(PeerHandle {
            worker: self.clone(),
            _detach: detach,
            sid,
            updates,
            next: 0,
        })
    }
}

impl PeerHandle {
    pub async fn connect(home: &FsPath, root: &FsPath, sid: Uuid) -> Result<Self> {
        use super::{Driver, HashMap, PathBuf, Weak};
        use std::sync::{Arc, LazyLock};
        static WORKERS: LazyLock<tokio::sync::Mutex<HashMap<PathBuf, Weak<Driver>>>> =
            LazyLock::new(Default::default);
        let mut pool = WORKERS.lock().await;
        pool.retain(|_, v| v.strong_count() > 0);
        let worker = if let Some(v) = pool.get(home).and_then(Weak::upgrade) {
            Worker(v)
        } else {
            let w = Worker::start(home).await?;
            pool.insert(home.into(), Arc::downgrade(&w.0));
            w
        };
        drop(pool);
        worker.join(root, sid).await
    }
    pub async fn fence(&self, own: Option<Uuid>) -> Result<()> {
        self.worker
            .request(|r| Command::Fence(self.sid, own, r))
            .await
    }
    pub async fn view(&self) -> Result<watch::Receiver<crate::peer::PeerView>> {
        self.worker.request(|r| Command::View(self.sid, r)).await
    }
    pub async fn update(&self, update: super::Update) -> Result<()> {
        self.worker
            .request(|r| Command::Update(self.sid, update, r))
            .await
    }
    // A read can run without the worker acknowledging its activity label.
    // Never use this lossy path for state, sharing permissions or settlement.
    pub fn activity(&self, phase: String) {
        let (reply, _) = tokio::sync::oneshot::channel();
        let _ = self.worker.enqueue(Command::Update(
            self.sid,
            super::Update::Activity(phase),
            reply,
        ));
    }
    pub fn read(&self) -> ReservationGuard {
        ReservationGuard {
            worker: self.worker.clone(),
            sid: self.sid,
            command: 0,
        }
    }

    pub async fn observe(&mut self) -> Result<Watermark> {
        let deadline = Instant::now() + SETTLE;
        loop {
            self.updates.borrow_and_update();
            if let Some(seen) = self
                .worker
                .request(|r| Command::Observe(self.sid, r))
                .await?
            {
                return Ok(seen);
            }
            ensure!(Instant::now() < deadline, "Peer membership has not settled");
            self.wait(deadline).await?;
        }
    }

    async fn wait(&mut self, deadline: Instant) -> Result<()> {
        tokio::select! {
            event = self.updates.changed() => event.context("Peer worker stopped"),
            _ = sleep_until(deadline.min(Instant::now()+RETRY)) => Ok(()),
        }
    }

    pub async fn reserve(
        &mut self,
        seen: &Watermark,
        paths: Paths,
        wait: Duration,
        cancel: &CancellationToken,
        waiting: impl FnOnce(),
    ) -> Result<ReservationGuard> {
        let deadline = Instant::now()
            .checked_add(wait)
            .context("Invalid wait interval")?;
        self.next = self.next.checked_add(1).context("Command ID overflow")?;
        let command = self.next;
        let mut report = Some(waiting);
        loop {
            ensure!(!cancel.is_cancelled(), "Interrupted");
            // Arm before the check to cover a release racing the reply. Never
            // cancel an in-flight admission: settle a raced grant explicitly.
            self.updates.borrow_and_update();
            let decision = self
                .worker
                .request(|r| Command::Admit(self.sid, seen.clone(), command, paths.clone(), r))
                .await?;
            match decision {
                Decision::Clear => {
                    let guard = ReservationGuard {
                        worker: self.worker.clone(),
                        sid: self.sid,
                        command,
                    };
                    if cancel.is_cancelled() {
                        guard.complete(None).await?;
                        anyhow::bail!("Interrupted");
                    }
                    return Ok(guard);
                }
                Decision::Conflict => anyhow::bail!(
                    "[conflict] Peer changes invalidated this request. Read the affected files again."
                ),
                Decision::Wait => (),
            }
            ensure!(
                Instant::now() < deadline,
                "[conflict] Peer reservation timed out"
            );
            if let Some(notify) = report.take() {
                notify();
            }
            tokio::select! {
                _ = cancel.cancelled() => anyhow::bail!("Interrupted"),
                result = self.wait(deadline) => result?,
            }
            ensure!(
                Instant::now() < deadline,
                "[conflict] Peer reservation timed out"
            );
        }
    }

    pub(in crate::peer) async fn leave(self) -> Result<()> {
        let deadline = Instant::now() + SETTLE;
        while !self.worker.request(|r| Command::Leave(self.sid, r)).await? {
            ensure!(Instant::now() < deadline, "Peer departure gate timeout");
            sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }
}

/// Dropping this token cannot prove that all child processes have stopped.
/// Leave the session busy until explicit completion after verification.
#[must_use = "complete the reservation after child settlement and final observation"]
pub(crate) struct ReservationGuard {
    worker: Worker,
    sid: Uuid,
    command: u64,
}

impl ReservationGuard {
    /// None means verified unchanged or never launched. Invalidate the whole
    /// workspace when a final observation could not be verified.
    pub async fn complete(self, changes: Option<Paths>) -> Result<()> {
        let deadline = Instant::now() + SETTLE;
        if self.command == 0 && changes.is_none() {
            return Ok(());
        }
        while !self
            .worker
            .request(|r| Command::Complete(self.sid, self.command, changes.clone(), r))
            .await?
        {
            ensure!(
                Instant::now() < deadline,
                "Reservation remains held: completion gate timeout"
            );
            sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }
}
