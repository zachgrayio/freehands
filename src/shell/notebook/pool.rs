//! Single-use inspectors scoped to the agent's turn task. Read waves are
//! polled in that task; only worker startup runs in separate Tokio tasks.
//! Dropping a turn aborts its launches and drops all unclaimed workers.
use super::{NotebookView, ToolMode, Worker};
use anyhow::Result;
use futures_util::future::join_all;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

tokio::task_local! { static ACTIVE: RefCell<Pool>; }

type Launch = AbortOnDropHandle<Result<Option<Worker>>>;

struct Context {
    mode: ToolMode,
    cwd: PathBuf,
    session: PathBuf,
    stop: CancellationToken,
}

impl Context {
    async fn start(self: Arc<Self>) -> Result<Option<Worker>> {
        if self.stop.is_cancelled() {
            return Ok(None);
        }
        let Ok(mut worker) = Worker::spawn(
            &self.cwd,
            &self.session,
            NotebookView::default(),
            self.mode,
            false,
        )
        .await
        else {
            // Speculation must not fail an unrelated turn. A cold launch will
            // report errors through the usual tool response if actually needed.
            return Ok(None);
        };
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => (),
            result = worker.handshake() => if result.is_ok() { return Ok(Some(worker)); },
        }
        worker.shutdown().await?;
        Ok(None)
    }
}

struct Pool {
    context: Arc<Context>,
    limit: usize,
    target: usize,
    workers: Vec<Launch>,
}

impl Pool {
    fn fill(&mut self, demand: usize) {
        self.target = self.target.max(demand.min(self.limit));
        while self.workers.len() < self.target {
            self.workers.push(AbortOnDropHandle::new(tokio::spawn(
                self.context.clone().start(),
            )));
        }
    }

    fn claim(&mut self, mode: ToolMode, cwd: &Path, session: &Path) -> Option<Launch> {
        if self.context.mode != mode
            || self.context.cwd != cwd
            || self.context.session != session
            || self.workers.is_empty()
        {
            return None;
        }
        // Prefer a ready worker. Otherwise claim the oldest in-flight launch
        // instead of duplicating it on a fast first model response.
        let index = self
            .workers
            .iter()
            .position(Launch::is_finished)
            .unwrap_or(0);
        Some(self.workers.remove(index))
    }
}

pub(crate) async fn during<T>(
    mode: ToolMode,
    cwd: PathBuf,
    session: PathBuf,
    limit: usize,
    cancel: &CancellationToken,
    turn: impl Future<Output = T>,
) -> (T, Result<()>) {
    let context = Arc::new(Context {
        mode,
        cwd,
        session,
        stop: cancel.child_token(),
    });
    let mut pool = Pool {
        context,
        limit: limit.min(4),
        target: 0,
        workers: Vec::new(),
    };
    pool.fill(2);
    ACTIVE
        .scope(RefCell::new(pool), async {
            let result = turn.await;
            let workers = ACTIVE.with(|p| {
                let mut pool = p.borrow_mut();
                pool.context.stop.cancel();
                std::mem::take(&mut pool.workers)
            });
            // Join every launch and drain every supervisor even if one fails.
            let cleanup = join_all(workers.into_iter().map(|task| async move {
                if let Some(mut worker) = task.await?? {
                    worker.shutdown().await?;
                }
                Ok(())
            }))
            .await;
            (result, cleanup.into_iter().collect())
        })
        .await
}

/// Replenish after the wave has drained, never alongside active inspectors.
pub(crate) fn replenish(demand: usize) {
    let _ = ACTIVE.try_with(|p| p.borrow_mut().fill(demand));
}

pub(super) async fn take(mode: ToolMode, cwd: &Path, session: &Path) -> Result<Option<Worker>> {
    if super::super::writers::has_reservation() {
        return Ok(None);
    }
    let launch = ACTIVE
        .try_with(|p| p.borrow_mut().claim(mode, cwd, session))
        .ok()
        .flatten();
    if let Some(task) = launch
        && let Some(mut worker) = task.await??
    {
        if matches!(worker.child.inner_mut().try_wait(), Ok(None)) {
            return Ok(Some(worker));
        }
        worker.shutdown().await?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::{ACTIVE, during, replenish};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn dropped_turn_aborts_pending_launches() {
        let (started, ready) = tokio::sync::oneshot::channel();
        let (guard, stopped) = tokio::sync::oneshot::channel::<()>();
        let turn = tokio::spawn(async move {
            during(
                "missing".parse().expect("valid provider ID"),
                ".".into(),
                ".".into(),
                0,
                &CancellationToken::new(),
                async {
                    ACTIVE.with(|pool| {
                        let task = tokio::spawn(async move {
                            let _guard = guard;
                            let _ = started.send(());
                            std::future::pending().await
                        });
                        pool.borrow_mut().workers.push(super::Launch::new(task));
                    });
                    std::future::pending::<()>().await
                },
            )
            .await
        });
        ready.await.expect("started launch");
        turn.abort();
        assert!(turn.await.is_err());
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(2), stopped)
                .await
                .expect("launch still running")
                .is_err()
        );
    }

    #[tokio::test]
    async fn sizing_respects_read_limit_and_turn_scope() {
        // An unregistered mode exercises failed speculative startup without
        // needing an installed provider or starting a real subprocess.
        let mode = "missing".parse().expect("valid provider ID");
        for (limit, initial, peak) in [(1, 1, 1), (3, 2, 3), (8, 2, 4)] {
            let (_, cleanup) = during(
                mode,
                ".".into(),
                ".".into(),
                limit,
                &CancellationToken::new(),
                async {
                    let size = || ACTIVE.with(|pool| pool.borrow().workers.len());
                    assert_eq!(size(), initial);
                    replenish(10);
                    assert_eq!(size(), peak);
                    replenish(1);
                    assert_eq!(size(), peak);
                    tokio::task::yield_now().await;
                },
            )
            .await;
            cleanup.expect("failed speculation does not fail the turn");
            assert!(ACTIVE.try_with(|_| ()).is_err());
        }
    }
}
