//! Pipes are blocking handles on Windows. Keep them off the Tokio workers (and
//! its blocking pool, which the runtime waits for on exit). Only one writer
//! ever touches stdout, including during simultaneous model and tool streams.
use agent_client_protocol_schema::v1::{Error, RequestId};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

const FRAME: usize = 16 << 20;
const STALL: Duration = Duration::from_secs(10);
pub(super) type Frame = Result<Value, Error>;

pub(super) fn input() -> mpsc::Receiver<Frame> {
    let (tx, rx) = mpsc::channel(2);
    std::thread::spawn(move || {
        let mut reader = io::stdin().lock();
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let mut limited = reader.by_ref().take((FRAME + 1) as u64);
            let msg = match limited.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) if n > FRAME => Err(Error::invalid_request()),
                _ => serde_json::from_slice(&buf).map_err(|_| Error::parse_error()),
            };
            if tx.blocking_send(msg).is_err() {
                break;
            }
            if buf.len() > FRAME && !buf.ends_with(b"\n") && reader.skip_until(b'\n').is_err() {
                break;
            }
        }
    });
    rx
}

struct Line(Vec<u8>, #[allow(dead_code)] OwnedSemaphorePermit);
#[derive(Clone)]
pub(super) struct Output {
    tx: mpsc::Sender<Line>,
    budget: Arc<Semaphore>,
    pub closed: CancellationToken,
}
impl Output {
    pub fn start() -> (Self, tokio::task::JoinHandle<()>) {
        let (tx, mut rx) = mpsc::channel::<Line>(1024);
        let (progress, mut watch) = watch::channel(None);
        let closed = CancellationToken::new();
        std::thread::spawn(move || {
            while let Some(line) = rx.blocking_recv() {
                progress.send_replace(Some(Instant::now()));
                let mut stdout = io::stdout().lock();
                if stdout
                    .write_all(&line.0)
                    .and_then(|_| stdout.flush())
                    .is_err()
                {
                    break;
                }
                progress.send_replace(None);
            }
        });
        let stop = closed.clone();
        let monitor = tokio::spawn(async move {
            loop {
                let writing = *watch.borrow_and_update();
                tokio::select! {
                    r=watch.changed()=>if r.is_err(){break;},
                    _=tokio::time::sleep_until(writing.unwrap_or_else(Instant::now)+STALL), if writing.is_some()=>break,
                }
            }
            stop.cancel();
        });
        (
            Self {
                tx,
                budget: Arc::new(Semaphore::new(64 << 20)),
                closed,
            },
            monitor,
        )
    }
    fn encode(value: Value) -> Vec<u8> {
        let mut data = serde_json::to_vec(&value).expect("JSON value");
        data.push(b'\n');
        data
    }
    // Synchronous event callbacks must never block a model reader. On overload
    // close the connection rather than lose a notification or grow indefinitely.
    pub fn push(&self, value: Value) {
        let data = Self::encode(value);
        if let Ok(permit) = self
            .budget
            .clone()
            .try_acquire_many_owned(data.len() as u32)
            && self.tx.try_send(Line(data, permit)).is_ok()
        {
            return;
        }
        self.closed.cancel();
    }
    pub async fn send(&self, value: Value) -> Result<(), Error> {
        let data = Self::encode(value);
        if data.len() > 64 << 20 {
            return Err(Error::internal_error());
        }
        tokio::select! {
            _=self.closed.cancelled()=> Err(Error::internal_error()),
            result=async {
                let permit=self.budget.clone().acquire_many_owned(data.len() as u32).await.unwrap();
                self.tx.send(Line(data,permit)).await
            }=> result.map_err(|_|Error::internal_error()),
        }
    }
    pub async fn reply(&self, id: RequestId, result: Frame) {
        let message = match result {
            Ok(r) => json!({"jsonrpc":"2.0","id":id,"result":r}),
            Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e}),
        };
        if self.send(message).await.is_err() {
            self.closed.cancel();
        }
    }
}
