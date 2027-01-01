//! Input queue, cancellation and progress delivery shared with frontends.
use crate::session::undo::{Snapshots, Turn};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

/// Streaming progress and status events emitted by an active turn.
#[non_exhaustive]
pub enum Event {
    /// Incremental streamed assistant text delta.
    Text(String),
    /// Completed output for a response that supplied no text deltas.
    UnstreamedText(String),
    /// Incremental reasoning summary text delta.
    Thinking(String),
    /// Latest measured context usage and estimated cumulative cost.
    Usage {
        /// Prompt input tokens for the most recent response.
        context: u64,
        /// Estimated cumulative session cost in USD, if pricing is known.
        cost: Option<f64>,
    },
    /// Informational status line for display to the user.
    Line(String),
    /// Snapshot verification is unavailable for this turn or command.
    SnapshotWarning {
        /// Local diagnostic; may include private filesystem paths.
        reason: String,
        /// User-facing explanation suitable for an editor notice.
        impact: &'static str,
    },
    /// Retry notification emitted before repeating a model request.
    Retry(String),
    /// Model request submitted; waiting for headers or first event.
    Waiting,
    /// Elapsed time until HTTP/2 headers or the first WebSocket event.
    FirstResponse(Duration),
    /// Summary timing and encoded payload size of a completed model response.
    Response {
        /// Total wall-clock duration of the request.
        elapsed: Duration,
        /// Seconds to first text or reasoning delta, if any.
        ttft: Option<f32>,
        /// Encoded request body size in bytes.
        bytes: usize,
    },
    /// Tool execution started.
    Tool {
        /// Model call ID used to match out-of-order completions.
        id: String,
        /// Short human-readable title for the tool call.
        title: String,
        /// Language of the displayed command.
        tool: crate::shell::ToolMode,
        /// Raw command or notebook cell being executed.
        command: String,
        /// Latest CPU, RAM, and process tree sample for this invocation, retained after exit.
        resources: tokio::sync::watch::Receiver<crate::shell::ProcessReport>,
    },
    /// Tool execution completed.
    ToolResult {
        /// Model call ID used to match out-of-order completions.
        id: String,
        /// One-line summary including exit code and duration.
        summary: String,
        /// Host invocation identity for joining the live notebook preview. Absent for help.
        output_file: Option<std::path::PathBuf>,
        /// Bounded sample for the local process disclosure. Not a model message.
        processes: crate::shell::ProcessReport,
        /// Bounded preview of combined command output.
        output: String,
    },
    /// Live preview of workspace unified diff changes.
    Workspace(Arc<String>),
    /// Private in-memory disclosures for the preceding local workspace preview.
    IgnoredPreviews(crate::session::undo::IgnoredPreviews),
    /// Undoable per-file checkpoints recorded after a command.
    Checkpoints(crate::session::undo::Checkpoints),
    /// Queued user steering message accepted by the model.
    Steered(String),
}
#[derive(Default)]
struct Inbox {
    queue: Mutex<VecDeque<String>>,
    ready: Notify,
    steerable: AtomicBool,
}

// The hint must disappear even if cancellation drops the socket future.
pub(super) struct SteeringWindow<'a>(&'a AtomicBool);
impl SteeringWindow<'_> {
    pub(super) fn set(&self, available: bool) {
        self.0.store(available, Ordering::Relaxed);
    }
}
impl Drop for SteeringWindow<'_> {
    fn drop(&mut self) {
        self.set(false);
    }
}

pub(crate) trait Observer: Send + Sync {
    // Terminal tool status is delivered only after the command checkpoint,
    // so an editor never has to reopen an already completed tool call.
    fn completed<'a>(
        &'a self,
        output: &'a std::path::Path,
        text: &'a str,
        exit: i32,
        edits: Option<&'a crate::session::undo::CommandEdits>,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, ()>;

    fn emit<'a>(
        &'a self,
        event: Event,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, ()>;
}

// The common channel path needs neither dynamic dispatch nor a boxed
// future per delta. Only a custom, asynchronous observer erases its type.
#[derive(Clone)]
enum Delivery {
    Channel(mpsc::Sender<Event>),
    Observer(Arc<dyn Observer>),
}
/// Shared handle for cancelling a turn, queueing follow-ups, and delivering UI events.
#[derive(Clone)]
pub struct Control {
    inbox: Arc<Inbox>,
    /// Token cancelled when the caller interrupts or shuts down the turn.
    pub cancel: CancellationToken,
    /// Gate local tools on a checkpoint for change tracking and peer invalidation.
    pub workspace: Option<tokio::sync::watch::Receiver<Option<Arc<Turn>>>>,
    delivery: Delivery,
}
impl Control {
    /// Drain the bounded receiver concurrently with the turn, or drop it
    /// immediately if the caller doesn't need progress events.
    pub fn new() -> (Self, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel(128);
        (
            Self {
                inbox: Arc::default(),
                cancel: CancellationToken::new(),
                workspace: None,
                delivery: Delivery::Channel(tx),
            },
            rx,
        )
    }
    /// Install the tool gate immediately. Await the returned future before or
    /// alongside the model request, then finish the checkpoint even on failure.
    pub fn checkpoint(
        &mut self,
        repo: anyhow::Result<Snapshots>,
        label: &str,
    ) -> impl Future<Output = Option<Arc<Turn>>> + use<> {
        let (tx, rx) = tokio::sync::watch::channel(None);
        self.workspace = Some(rx);
        let control = self.clone();
        let label: String = label.chars().take(200).collect();
        async move {
            let checkpoint = match repo {
                Ok(repo) => repo.checkpoint_for(&label, true).await,
                Err(error) => Err(error),
            };
            match checkpoint {
                Ok(turn) => {
                    let turn = Arc::new(turn);
                    tx.send_replace(Some(turn.clone()));
                    Some(turn)
                }
                Err(error) => {
                    // Dropping tx releases waiting tools only after the warning.
                    control.snapshot_warning(error).await;
                    None
                }
            }
        }
    }

    pub(super) async fn snapshot_warning(&self, error: anyhow::Error) {
        self.emit(Event::SnapshotWarning {
            reason: error.to_string(),
            impact: "Peering cannot verify file changes. Reserved edits invalidate the whole workspace. \
                     Writes during unreserved reads can go undetected.",
        }).await;
    }

    pub(crate) fn observed(cancel: CancellationToken, observer: impl Observer + 'static) -> Self {
        Self {
            workspace: None,
            delivery: Delivery::Observer(Arc::new(observer)),
            inbox: Arc::default(),
            cancel,
        }
    }
    /// Whether the active response currently accepts a live steering attempt.
    /// A display hint only: enqueue remains safe across phase changes.
    pub fn can_steer(&self) -> bool {
        self.inbox.steerable.load(Ordering::Relaxed)
    }
    pub(super) fn steering_window(&self) -> SteeringWindow<'_> {
        SteeringWindow(&self.inbox.steerable)
    }
    /// Append a queued follow-up or steering message to the inbox.
    ///
    /// # Panics
    ///
    /// Panics if the inbox mutex is poisoned.
    pub fn enqueue(&self, s: String) {
        self.inbox
            .queue
            .lock()
            .expect("inbox mutex poisoned")
            .push_back(s);
        self.inbox.ready.notify_one()
    }
    /// Remove and return the most recently queued message, if any.
    ///
    /// # Panics
    ///
    /// Panics if the inbox mutex is poisoned.
    pub fn recall(&self) -> Option<String> {
        self.inbox
            .queue
            .lock()
            .expect("inbox mutex poisoned")
            .pop_back()
    }
    /// Remove and return the oldest queued message, if any.
    ///
    /// # Panics
    ///
    /// Panics if the inbox mutex is poisoned.
    pub fn pop(&self) -> Option<String> {
        self.inbox
            .queue
            .lock()
            .expect("inbox mutex poisoned")
            .pop_front()
    }
    /// Owned snapshot for inspection. Use `pop` or `recall` to consume input.
    ///
    /// # Panics
    ///
    /// Panics if the inbox mutex is poisoned.
    pub fn queued(&self) -> Vec<String> {
        self.inbox
            .queue
            .lock()
            .expect("inbox mutex poisoned")
            .iter()
            .cloned()
            .collect()
    }
    /// Return single-line previews of up to the three most recent queued messages.
    ///
    /// # Panics
    ///
    /// Panics if the inbox mutex is poisoned.
    pub fn previews(&self) -> Vec<String> {
        let queue = self.inbox.queue.lock().expect("inbox mutex poisoned");
        queue
            .iter()
            .skip(queue.len().saturating_sub(3))
            .map(|s| s.chars().take(160).take_while(|c| *c != '\n').collect())
            .collect()
    }
    /// Push a message back to the front of the inbox queue.
    ///
    /// # Panics
    ///
    /// Panics if the inbox mutex is poisoned.
    pub fn restore(&self, text: String) {
        self.inbox
            .queue
            .lock()
            .expect("inbox mutex poisoned")
            .push_front(text);
        self.inbox.ready.notify_one()
    }
    pub(super) async fn next(&self) -> String {
        loop {
            if let Some(s) = self.pop() {
                return s;
            }
            self.inbox.ready.notified().await
        }
    }
    pub(super) fn observer(&self) -> Option<&dyn Observer> {
        match &self.delivery {
            Delivery::Observer(observer) => Some(observer.as_ref()),
            Delivery::Channel(_) => None,
        }
    }
    pub(super) fn has_display(&self) -> bool {
        matches!(&self.delivery, Delivery::Channel(tx) if !tx.is_closed())
    }
    pub(crate) async fn emit(&self, e: Event) {
        tokio::select! {
            biased;
            _ = async {
                match &self.delivery {
                    Delivery::Channel(tx) => { let _ = tx.send(e).await; },
                    Delivery::Observer(observer) => observer.emit(e, &self.cancel).await,
                }
            } => (),
            _ = self.cancel.cancelled() => (),
        }
    }
}
