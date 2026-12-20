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

struct Line {
    data: Vec<u8>,
    _bytes: OwnedSemaphorePermit,
    _slot: Option<OwnedSemaphorePermit>,
}
#[derive(Clone)]
pub(super) struct Output {
    tx: mpsc::Sender<Line>,
    budget: Arc<Semaphore>,
    updates: Arc<Semaphore>,
    replies: Arc<Semaphore>,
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
                    .write_all(&line.data)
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
                // Leave headroom for replies, so output pressure cannot keep
                // the dispatcher from reading session/cancel notifications.
                budget: Arc::new(Semaphore::new(60 << 20)),
                updates: Arc::new(Semaphore::new(896)),
                replies: Arc::new(Semaphore::new(4 << 20)),
                closed,
            },
            monitor,
        )
    }
    pub fn encode(value: impl serde::Serialize) -> Vec<u8> {
        let mut data = serde_json::to_vec(&value).expect("JSON value");
        data.push(b'\n');
        data
    }
    pub fn preview(&self, data: Vec<u8>) {
        // A preview is replaceable; the terminal tool update is not.
        if let Ok(slot) = self.updates.clone().try_acquire_owned()
            && let Ok(bytes) = self
                .budget
                .clone()
                .try_acquire_many_owned(data.len() as u32)
        {
            let _ = self.tx.try_send(Line {
                data,
                _bytes: bytes,
                _slot: Some(slot),
            });
        }
    }
    pub async fn send_encoded(&self, data: Vec<u8>) -> Result<(), Error> {
        if data.len() > 60 << 20 {
            return Err(Error::internal_error());
        }
        let write = async {
            let slot = self
                .updates
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| Error::internal_error())?;
            let bytes = self
                .budget
                .clone()
                .acquire_many_owned(data.len() as u32)
                .await
                .map_err(|_| Error::internal_error())?;
            self.tx
                .send(Line {
                    data,
                    _bytes: bytes,
                    _slot: Some(slot),
                })
                .await
                .map_err(|_| Error::internal_error())
        };
        tokio::select! {
            _=self.closed.cancelled()=> Err(Error::internal_error()),
            result=tokio::time::timeout(STALL,write)=> result.map_err(|_| Error::internal_error())?,
        }
    }
    pub async fn reply(&self, id: RequestId, result: Frame) {
        let message = match result {
            Ok(r) => json!({"jsonrpc":"2.0","id":id,"result":r}),
            Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e}),
        };
        let data = Self::encode(message);
        let send = async {
            let bytes = self
                .replies
                .clone()
                .acquire_many_owned(data.len() as u32)
                .await
                .ok()?;
            self.tx
                .send(Line {
                    data,
                    _bytes: bytes,
                    _slot: None,
                })
                .await
                .ok()
        };
        tokio::select! {
            _ = self.closed.cancelled() => return,
            result = tokio::time::timeout(STALL,send) => if matches!(result,Ok(Some(()))) { return; },
        }
        self.closed.cancel();
    }
}
