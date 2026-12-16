//! Input queue, cancellation and progress delivery shared with frontends.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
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
    Tool(String),
}
#[derive(Default)]
struct Inbox {
    queue: Mutex<VecDeque<String>>,
    ready: Notify,
}
#[derive(Clone)]
pub struct Control {
    inbox: Arc<Inbox>,
    pub cancel: CancellationToken,
    emit: Arc<dyn Fn(Event) -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>,
}
impl Control {
    /// Drain the bounded receiver concurrently with the turn, or drop it
    /// immediately if the caller doesn't need progress events.
    pub fn new() -> (Self, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel(128);
        (
            Self::observed(CancellationToken::new(), move |event| {
                let tx = tx.clone();
                async move {
                    let _ = tx.send(event).await;
                }
            }),
            rx,
        )
    }
    pub(crate) fn observed<F: Future<Output = ()> + Send + 'static>(
        cancel: CancellationToken,
        emit: impl Fn(Event) -> F + Send + Sync + 'static,
    ) -> Self {
        Self {
            emit: Arc::new(move |event| Box::pin(emit(event))),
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
    pub(super) async fn emit(&self, e: Event) {
        tokio::select! {
            biased;
            _ = (self.emit)(e) => (),
            _ = self.cancel.cancelled() => (),
        }
    }
}
