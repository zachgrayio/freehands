//! Input queue, cancellation and progress delivery shared with frontends.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

pub enum Event {
    Text(String),
    /// Completed output for a response that supplied no text deltas.
    UnstreamedText(String),
    Thinking(String),
    Usage {
        context: u64,
        cost: Option<f64>,
    },
    Line(String),
    Retry(String),
    Waiting,
    FirstResponse(Duration),
    Response {
        elapsed: Duration,
        ttft: Option<f32>,
        bytes: usize,
    },
    Tool {
        title: String,
        command: String,
    },
    ToolResult {
        summary: String,
        output: String,
    },
    Workspace(Arc<String>),
    Checkpoints(crate::session::undo::Checkpoints),
    Steered(String),
}
#[derive(Default)]
struct Inbox {
    queue: Mutex<VecDeque<String>>,
    ready: Notify,
}
pub(crate) trait Observer: Send + Sync {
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
#[derive(Clone)]
pub struct Control {
    inbox: Arc<Inbox>,
    pub cancel: CancellationToken,
    /// Opt in to display-only workspace changes while running local commands.
    pub workspace: Option<tokio::sync::watch::Receiver<Option<Arc<crate::session::undo::Turn>>>>,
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
    pub(crate) fn observed(cancel: CancellationToken, observer: impl Observer + 'static) -> Self {
        Self {
            workspace: None,
            delivery: Delivery::Observer(Arc::new(observer)),
            inbox: Arc::default(),
            cancel,
        }
    }
    pub fn enqueue(&self, s: String) {
        self.inbox.queue.lock().unwrap().push_back(s);
        self.inbox.ready.notify_one()
    }
    pub fn recall(&self) -> Option<String> {
        self.inbox.queue.lock().unwrap().pop_back()
    }
    pub fn pop(&self) -> Option<String> {
        self.inbox.queue.lock().unwrap().pop_front()
    }
    /// Owned snapshot for inspection. Use `pop` or `recall` to consume input.
    pub fn queued(&self) -> Vec<String> {
        self.inbox.queue.lock().unwrap().iter().cloned().collect()
    }
    pub fn previews(&self) -> Vec<String> {
        let queue = self.inbox.queue.lock().unwrap();
        queue
            .iter()
            .skip(queue.len().saturating_sub(3))
            .map(|s| s.chars().take(160).take_while(|c| *c != '\n').collect())
            .collect()
    }
    pub fn restore(&self, text: String) {
        self.inbox.queue.lock().unwrap().push_front(text);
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
    pub(super) fn has_display(&self) -> bool {
        matches!(&self.delivery, Delivery::Channel(tx) if !tx.is_closed())
    }
    pub(super) async fn emit(&self, e: Event) {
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
