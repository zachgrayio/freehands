//! Disposable, notebook-owned inspection slots. A launch task owns its process
//! until synchronous handoff. Dropping a waiter cannot abort process cleanup.
use super::{ToolMode, Worker};
use futures_util::future::join_all;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};
use tokio::{sync::Semaphore, task::JoinHandle};
use tokio_util::sync::CancellationToken;

// Limit speculative interpreters across all GUI/ACP sessions. Active calls
// are governed separately by each runner's configured read concurrency.
const MAX_IDLE: usize = 4;
static BUDGET: Semaphore = Semaphore::const_new(MAX_IDLE);

/// Speculative startup and checkout counts for this turn.
#[derive(Clone, Copy, Default, Debug)]
#[non_exhaustive]
pub struct InspectionStats {
    /// Initialization tasks started (including unused launches).
    pub launched: usize,
    /// Successful checkouts that did not wait for initialization.
    pub ready: usize,
    /// Successful checkouts claimed during initialization.
    pub pending: usize,
}

struct Context {
    mode: ToolMode,
    cwd: PathBuf,
    session: PathBuf,
}

impl Context {
    fn matches(&self, mode: ToolMode, cwd: &Path, session: &Path) -> bool {
        self.mode == mode && self.cwd == cwd && self.session == session
    }
}

#[derive(Default)]
pub(in crate::shell) struct Pool {
    context: Option<Arc<Context>>,
    slots: Vec<Slot>,
    failed: Arc<AtomicBool>,
    launched: usize,
    ready: AtomicUsize,
    pending: AtomicUsize,
}

struct Slot {
    claimed: AtomicBool,
    state: Arc<State>,
    task: JoinHandle<()>,
}

struct State {
    // One-shot completion latch, signalled on success, failure or cancellation.
    settled: CancellationToken,
    stop: CancellationToken,
    worker: Mutex<Option<Worker>>,
    retired: CancellationToken,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // Dropping a JoinHandle detaches rather than aborts. Its task still
        // owns startup, the permit and the supervisor until shutdown finishes.
        self.state.stop.cancel();
    }
}

impl State {
    fn take(&self) -> Option<Worker> {
        self.worker.lock().expect("inspector slot").take()
    }

    async fn serve(&self, context: &Context, failed: &AtomicBool) {
        let _settled = self.settled.clone().drop_guard();
        let mut worker = match Worker::spawn(
            &context.cwd,
            &context.session,
            None,
            context.mode,
            false,
            &self.stop,
        )
        .await
        {
            Ok(worker) => worker,
            Err(_) => {
                if !self.stop.is_cancelled() {
                    failed.store(true, Relaxed);
                }
                return;
            }
        };
        if let Some(result) = self.stop.run_until_cancelled(worker.handshake()).await {
            if result.is_ok() {
                *self.worker.lock().expect("inspector slot") = Some(worker);
                self.settled.cancel();
                self.stop.cancelled().await;
                let Some(unclaimed) = self.take() else {
                    return;
                };
                worker = unclaimed;
            } else {
                failed.store(true, Relaxed);
            }
        }
        self.settled.cancel();
        if let Err(error) = worker.shutdown().await {
            eprintln!("Retiring unused inspector: {error:#}");
        }
    }
}

impl Pool {
    pub(in crate::shell) fn stats(&self) -> InspectionStats {
        InspectionStats {
            launched: self.launched,
            ready: self.ready.load(Relaxed),
            pending: self.pending.load(Relaxed),
        }
    }

    pub(in crate::shell) async fn wait_for_startup(&self) {
        for slot in &self.slots {
            slot.state.settled.cancelled().await;
        }
    }

    async fn trim(&mut self, mut keep: usize) {
        // Retain unused launches (including pending ones) in arrival order.
        let mut slots: Vec<_> = self
            .slots
            .extract_if(.., |slot| {
                if keep > 0
                    && !slot.claimed.load(Relaxed)
                    && !slot.state.stop.is_cancelled()
                    && !slot.task.is_finished()
                {
                    keep -= 1;
                    false
                } else {
                    slot.state.stop.cancel();
                    true
                }
            })
            .collect();
        for result in join_all(slots.iter_mut().map(|s| &mut s.task)).await {
            if let Err(error) = result {
                eprintln!("Inspector startup task: {error}");
            }
        }
        if self.slots.is_empty() {
            self.context = None;
        }
    }

    pub(super) async fn finish(&mut self) {
        self.trim(0).await;
        *self = Self::default();
    }

    pub(in crate::shell) async fn prepare(
        &mut self,
        mode: ToolMode,
        cwd: &Path,
        session: &Path,
        demand: usize,
        cancel: &CancellationToken,
    ) {
        let demand = demand.min(MAX_IDLE);
        let eligible = demand > 0 && mode.prewarm_inspect() && !cancel.is_cancelled();
        let reuse = eligible
            && self
                .context
                .as_ref()
                .is_some_and(|c| c.matches(mode, cwd, session));
        self.trim(if reuse { demand } else { 0 }).await;
        if !eligible
            || self.slots.len() == demand
            || cancel.is_cancelled()
            || self.failed.load(Relaxed)
        {
            return;
        }
        let context = self.context.get_or_insert_with(|| {
            Arc::new(Context {
                mode,
                cwd: cwd.into(),
                session: session.into(),
            })
        });
        for _ in self.slots.len()..demand {
            let Ok(permit) = BUDGET.try_acquire() else {
                break;
            };
            let state = Arc::new(State {
                stop: cancel.child_token(),
                settled: CancellationToken::new(),
                worker: Mutex::new(None),
                retired: CancellationToken::new(),
            });
            let task = tokio::spawn({
                let state = state.clone();
                let context = context.clone();
                let failed = self.failed.clone();
                async move {
                    let _retired = state.retired.clone().drop_guard();
                    let _permit = permit;
                    state.serve(&context, &failed).await;
                }
            });
            self.launched += 1;
            self.slots.push(Slot {
                claimed: AtomicBool::new(false),
                state,
                task,
            });
        }
    }

    pub(super) async fn take(
        &self,
        mode: ToolMode,
        cwd: &Path,
        session: &Path,
        cancel: &CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Option<Worker> {
        let context = self.context.as_ref()?;
        if !context.matches(mode, cwd, session) || super::super::writers::has_reservation() {
            return None;
        }
        // Claim synchronously, prefer ready slots. Keep the task in the pool
        // even on deadline expiry; cancellation signals it to reap its child.
        for ready in [true, false] {
            for slot in &self.slots {
                let state = &slot.state;
                if state.stop.is_cancelled()
                    || (ready && !state.settled.is_cancelled())
                    || slot.claimed.swap(true, Relaxed)
                {
                    continue;
                }
                let _release = state.stop.clone().drop_guard();
                let pending = !state.settled.is_cancelled();
                if pending {
                    let ready = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => false,
                        _ = tokio::time::sleep_until(deadline) => false,
                        _ = state.settled.cancelled() => true,
                    };
                    if !ready {
                        state.stop.cancel();
                        state.retired.cancelled().await;
                        return None;
                    }
                }
                let mut guard = state.worker.lock().expect("inspector slot");
                let Some(worker) = guard.as_mut() else {
                    continue;
                };
                if !matches!(worker.child.inner_mut().try_wait(), Ok(None)) {
                    self.failed.store(true, Relaxed);
                    continue;
                }
                // Cancellation may have raced the handshake or lock acquisition.
                // Leave ownership with serve() so it can drain the supervisor.
                if cancel.is_cancelled() {
                    return None;
                }
                if state.stop.is_cancelled() {
                    continue;
                }
                let count = if pending { &self.pending } else { &self.ready };
                count.fetch_add(1, Relaxed);
                return guard.take();
            }
        }
        None
    }
}
