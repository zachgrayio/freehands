//! Tokio side: no transport loans or interprocess writer guards. An immutable
//! observation belongs to one model request, not to one claim attempt.
use super::{Command, Decision, Duration, FsPath, Paths, Uuid, Watermark, Worker, watch};
use crate::{
    peer::state::Rejection,
    shell::writers::{self, Writers},
};
use anyhow::{Context, Result, ensure};
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;

// Waiting for membership acknowledgements can include an OS liveness sweep
// and opening every new reader. This is separate from the edit lock timeout.
const SETTLE: Duration = Duration::from_secs(if cfg!(windows) { 15 } else { 2 });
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
    // A persistent notebook remains in the session's original pair of
    // observation jobs across separately admitted evaluations.
    #[cfg(windows)]
    pub(in crate::peer) notebook_job: Option<Writers>,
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
            #[cfg(windows)]
            notebook_job: None,
            updates,
        })
    }
}

// Hold the potentially last reference across awaits. On cancellation the
// owner thread still needs to be joined, never on the executor thread.
struct Retire<T: Send + 'static>(Option<T>);
impl<T: Send + 'static> Drop for Retire<T> {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || drop(value));
            } else {
                // A suspended future may be dropped outside the runtime.
                drop(value);
            }
        }
    }
}
impl PeerHandle {
    pub async fn connect(home: &FsPath, root: &FsPath, sid: Uuid) -> Result<Self> {
        // A join can perform blocking crash verification. Give each live
        // session its own owner so neither recovery nor a failed transport
        // can stall or poison sibling ACP/GUI sessions.
        let mut guard = Retire(Some(Worker::start(home).await?));
        let result = guard
            .0
            .as_ref()
            .context("Missing worker")?
            .join(root, sid)
            .await;
        if result.is_err()
            && let Some(worker) = guard.0.take()
        {
            tokio::task::spawn_blocking(move || drop(worker)).await?;
        }
        // On success the new peer holds another reference.
        drop(guard.0.take());
        result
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
            // Even a read can launch the persistent notebook. On Windows it
            // must be in the session job before a later reserved write reuses it.
            #[cfg(windows)]
            writers: self.notebook_job.clone(),
            #[cfg(unix)]
            writers: None,
            revalidated: false,
            armed: false,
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
        #[cfg(windows)]
        let writers = match &self.notebook_job {
            Some(job) => job.next_command(),
            None => Writers::new(self.sid)?,
        };
        #[cfg(unix)]
        let writers = Writers::new(self.sid)?;
        let command = writers.id;
        let mut guard = ReservationGuard {
            worker: self.worker.clone(),
            sid: self.sid,
            writers: Some(writers),
            revalidated: false,
            armed: false,
        };
        let mut report = Some(waiting);
        loop {
            ensure!(!cancel.is_cancelled(), "Interrupted");
            // Arm before the check to cover a release racing the reply. Never
            // cancel an in-flight admission: settle a raced grant explicitly.
            self.updates.borrow_and_update();
            guard.armed = true;
            let decision = self
                .worker
                .request(|r| Command::Admit(self.sid, seen.clone(), command, paths.clone(), r))
                .await?;
            guard.armed = matches!(decision, Decision::Clear | Decision::Revalidated);
            match decision {
                Decision::Clear | Decision::Revalidated => {
                    guard.revalidated = decision == Decision::Revalidated;
                    if cancel.is_cancelled() {
                        guard.complete(None).await?;
                        anyhow::bail!("Interrupted");
                    }
                    return Ok(guard);
                }
                Decision::Conflict(reason) => return Err(reason.into()),
                Decision::Wait => (),
            }
            ensure!(Instant::now() < deadline, Rejection::Timeout);
            if let Some(notify) = report.take() {
                notify();
            }
            tokio::select! {
                _ = cancel.cancelled() => anyhow::bail!("Interrupted"),
                result = self.wait(deadline) => result?,
            }
            ensure!(Instant::now() < deadline, Rejection::Timeout);
        }
    }

    pub(in crate::peer) async fn leave(self) -> Result<()> {
        let deadline = Instant::now() + SETTLE;
        let mut guard = Retire(Some(self));
        let peer = guard.0.as_ref().context("Missing peer")?;
        while !peer.worker.request(|r| Command::Leave(peer.sid, r)).await? {
            ensure!(Instant::now() < deadline, "Peer departure gate timeout");
            sleep(Duration::from_millis(5)).await;
        }
        let peer = guard.0.take();
        tokio::task::spawn_blocking(move || drop(peer)).await?;
        Ok(())
    }
}

/// On abandonment retain the writer evidence and invalidate conservatively.
#[must_use = "complete the reservation after child settlement and final observation"]
pub(crate) struct ReservationGuard {
    worker: Worker,
    sid: Uuid,
    pub(crate) writers: Option<Writers>,
    armed: bool,
    pub(crate) revalidated: bool,
}

impl ReservationGuard {
    pub(crate) fn reserved(&self) -> bool {
        self.armed
    }

    pub(crate) async fn track<T>(&self, work: impl Future<Output = T>) -> T {
        writers::track_command(
            self.writers.iter().cloned().collect(),
            self.reserved(),
            work,
        )
        .await
    }

    /// None means verified unchanged or never launched. Invalidate the whole
    /// workspace when a final observation could not be verified.
    pub async fn complete(mut self, changes: Option<Paths>) -> Result<()> {
        let deadline = Instant::now() + SETTLE;
        let command = if self.armed {
            self.writers.as_ref().context("Missing writer tracking")?.id
        } else {
            0
        };
        if command == 0 && changes.is_none() {
            return Ok(());
        }
        while !self
            .worker
            .request(|r| Command::Complete(self.sid, command, changes.clone(), r))
            .await?
        {
            ensure!(
                Instant::now() < deadline,
                "Reservation remains held: completion gate timeout"
            );
            sleep(Duration::from_millis(5)).await;
        }
        self.armed = false;
        Ok(())
    }
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(writers) = self.writers.take() else {
            return;
        };
        // Keep the mapping alive through verification. Never release a
        // different command, or infer quiescence from a disconnected client.
        // Release cannot share the bounded activity queue. A full queue
        // must never make an owner forget its last active reservation.
        let _ = self.worker.abandon.send((self.sid, writers));
        let _ = self.worker.notifier.notify();
    }
}

#[test]
fn retire_without_runtime_releases_owner() {
    let owner = std::sync::Arc::new(());
    drop(Retire(Some(owner.clone())));
    assert_eq!(std::sync::Arc::strong_count(&owner), 1);
}
