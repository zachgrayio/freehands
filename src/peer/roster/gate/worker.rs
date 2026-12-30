//! Isolated owner threads for live sessions. Notifications only wake the
//! owner; membership, reservations and the local queue remain authoritative.
use super::Ipc;
use super::{Decision, Id, Participant, Paths, Uuid, Watermark, recovery::Sweep};
use crate::peer::roster::JOIN_TIMEOUT;
#[cfg(not(target_os = "macos"))]
use crate::peer::roster::wake_node;
use anyhow::{Context, Result, ensure};
#[cfg(not(target_os = "macos"))]
use iceoryx2::port::listener::Listener;
use iceoryx2::{port::notifier::Notifier, prelude::*};
use std::{
    collections::{HashMap, HashSet},
    path::{Path as FsPath, PathBuf},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

pub(in crate::peer) mod client;

pub(in crate::peer) mod exchange;
use crate::peer::PeerView;
use exchange::{Exchange, Update};
type Control = local_threadsafe::Service;
const SWEEP: Duration = Duration::from_secs(2);
const CAPACITY: usize = 64;
const CONTROL_RETRY: Duration = Duration::from_millis(100);
const RELEASED: usize = 3;
const CLAIMED: usize = 5;
const LEFT: usize = 253;
const DEAD: usize = 254;
const JOINED: usize = 255;

type Reply<T> = oneshot::Sender<Result<T>>;

enum Command {
    #[cfg(all(test, unix))]
    Sweep(Uuid, Reply<Sweep>),
    Join(PathBuf, Uuid, Reply<watch::Receiver<u64>>),
    Observe(Uuid, Reply<Option<Watermark>>),
    Admit(Uuid, Watermark, u64, Paths, Reply<Decision>),
    Complete(Uuid, u64, Option<Paths>, Reply<bool>),
    Fence(Uuid, Option<Uuid>, Reply<()>),
    Leave(Uuid, Reply<bool>),
    View(Uuid, Reply<watch::Receiver<PeerView>>),
    Update(Uuid, Update, Reply<()>),
}

struct Session {
    abandoned: Option<crate::shell::writers::Writers>,
    exchange: Exchange,
    peer: Participant,
    #[cfg(not(target_os = "macos"))]
    listener: Listener<Ipc>,
    #[cfg(not(target_os = "macos"))]
    notifier: Notifier<Ipc>,
    #[cfg(target_os = "macos")]
    listener: crate::peer::roster::darwin::Wake,
    updates: watch::Sender<u64>,
    // Last field: hold this lock until all file-backed ports above have
    // closed. Never hold it while waiting for roster admission or a peer.
    lifecycle: crate::peer::roster::lifecycle_lock::Lifecycle,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.lifecycle.closing();
    }
}

impl Session {
    fn new(home: &FsPath, root: &FsPath, sid: Uuid) -> Result<Self> {
        // Cover the complete bundle (wake, bus, state and publisher), not
        // only the roster factory. Always take this before the roster lock.
        let path = {
            use sha2::{Digest, Sha256};
            let hash = Sha256::digest(root.as_os_str().as_encoded_bytes());
            home.join(format!("ipc-ports-{hash:x}.lock"))
        };
        let lifecycle = crate::peer::roster::lifecycle_lock::Lifecycle::new(&path)?;
        let guard = lifecycle.acquire(Instant::now())?;
        let peer = Participant::open(home, root, sid)?;
        #[cfg(target_os = "macos")]
        let listener = crate::peer::roster::darwin::Wake::bind(peer.me.instance)?;
        #[cfg(not(target_os = "macos"))]
        let (listener, notifier) = {
            let wake_owner = wake_node(home, &format!("fh-wake/{sid}"))?;
            let wake = wake_owner
                .service_builder(&format!("{}/wake", peer.scope).as_str().try_into()?)
                .event()
                .max_nodes(24)
                .max_listeners(16)
                .max_notifiers(24)
                .event_id_max_value(JOINED)
                .notifier_created_event(EventId::new(JOINED))
                .notifier_dropped_event(EventId::new(LEFT))
                .notifier_dead_event(EventId::new(DEAD))
                .open_or_create()?;
            (
                wake.listener_builder().create()?,
                wake.notifier_builder().create()?,
            )
        };
        let (updates, _) = watch::channel(0);
        let exchange = Exchange::open(&peer, sid)?;
        drop(guard);
        Ok(Self {
            lifecycle,
            abandoned: None,
            exchange,
            peer,
            listener,
            #[cfg(not(target_os = "macos"))]
            notifier,
            updates,
        })
    }

    fn signal(&self, id: usize) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let roster = self.peer.roster()?;
            for m in &roster.members[..roster.count as usize] {
                // Departed and saturated recipients are handled by the
                // periodic sweep, just like missed IPC notifications.
                let _ = self.listener.send(m.instance, id);
            }
        }
        #[cfg(not(target_os = "macos"))]
        self.notifier
            .notify_with_custom_event_id(EventId::new(id))?;
        Ok(())
    }
}

struct Owner {
    home: PathBuf,
    sessions: HashMap<Uuid, Session>,
    next_sweep: Option<Instant>,
    abandoned: std::sync::mpsc::Receiver<(Uuid, crate::shell::writers::Writers)>,
}

impl Owner {
    fn session(&mut self, sid: Uuid) -> Result<&mut Session> {
        self.sessions
            .get_mut(&sid)
            .context("Session not registered")
    }

    fn join(&mut self, root: PathBuf, sid: Uuid) -> Result<watch::Receiver<u64>> {
        ensure!(!self.sessions.contains_key(&sid), "Already registered");
        let deadline = Instant::now() + JOIN_TIMEOUT;
        let mut backoff = Duration::from_millis(2);
        // Readers in other workers can pin the previous board until LEFT
        // is processed. Retry outside the Windows lifecycle lock.
        let mut session = loop {
            match Session::new(&self.home, &root, sid) {
                Ok(s) => break s,
                Err(e)
                    if Instant::now() < deadline
                        && matches!(
                            e.downcast_ref::<crate::peer::roster::BlackboardCreateError>(),
                            Some(crate::peer::roster::BlackboardCreateError::AlreadyExists)
                        ) =>
                {
                    thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_millis(80));
                }
                Err(e) => return Err(e),
            }
        };
        while !session.peer.register()? {
            ensure!(Instant::now() < deadline, "Roster busy during join");
            // Avoid synchronized retries: each attempt enumerates OS nodes.
            thread::sleep(backoff + Duration::from_millis(u64::from(sid.as_bytes()[0] % 13)));
            backoff = (backoff * 2).min(Duration::from_millis(80));
        }
        session.refresh_local();
        let receiver = session.updates.subscribe();
        self.sessions.insert(sid, session);
        // The creation event can precede registration. Explicitly wake
        // listeners again after publishing the new membership epoch.
        self.session(sid)?.signal(JOINED)?;
        self.session(sid)?.hello(None)?;
        Ok(receiver)
    }

    fn dispatch(&mut self, command: Command) {
        match command {
            #[cfg(all(test, unix))]
            Command::Sweep(sid, reply) => {
                let _ = reply.send(self.session(sid).and_then(|s| s.peer.sweep()));
            }
            Command::View(sid, reply) => {
                let _ = reply.send(self.session(sid).map(|s| s.exchange.view.subscribe()));
            }
            Command::Update(sid, change, reply) => {
                let _ = reply.send(self.session(sid).and_then(|s| s.update(change)));
            }
            Command::Join(root, sid, reply) => {
                if !reply.is_closed() && reply.send(self.join(root, sid)).is_err() {
                    // A cancelled join can leave a registered session without a receiver.
                    self.next_sweep = Some(Instant::now());
                }
            }
            Command::Observe(sid, reply) => {
                let _ = reply.send(self.session(sid).and_then(|s| {
                    let roster = s.peer.roster()?;
                    if !roster.ready() {
                        return Ok(None);
                    }
                    // Join acknowledges our own slot immediately. The other owners
                    // can finish the epoch before this batch reaches refresh().
                    if s.peer.others.len() + 1 != usize::from(roster.count)
                        && !s.peer.current_readers(&roster)?
                    {
                        return Ok(None);
                    }
                    let seen = s.peer.observe()?;
                    s.refresh_view()?;
                    Ok(Some(seen))
                }));
            }
            Command::Admit(sid, seen, command, paths, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(self.session(sid).and_then(|s| {
                        let result = s.peer.admit(&seen, command, paths)?;
                        if matches!(result, Decision::Clear | Decision::Revalidated) {
                            s.refresh_local();
                            let _ = s.signal(CLAIMED);
                        } else if result == Decision::Wait {
                            // A claim notification can race this command. Refresh
                            // before sending the first contention diagnostic.
                            let _ = s.refresh_view();
                        }
                        Ok(result)
                    }));
                }
            }
            Command::Complete(sid, command, changes, reply) => {
                let result = self.session(sid).and_then(|s| {
                    let settled = s.peer.complete(command, changes.as_ref())?;
                    if settled {
                        // A missed release hint does not undo a committed update.
                        s.refresh_local();
                        let _ = s.signal(RELEASED);
                    }
                    Ok(settled)
                });
                let _ = reply.send(result);
            }
            Command::Fence(sid, own, reply) => {
                let _ = reply.send(self.session(sid).and_then(|s| s.peer.fence(own)));
            }
            Command::Leave(sid, reply) => {
                let result = self.session(sid).and_then(|s| s.peer.leave());
                if matches!(result, Ok(true))
                    && let Some(mut session) = self.sessions.remove(&sid)
                {
                    // A following join can reuse this session ID in the same
                    // dispatch batch, before refresh drops departed readers.
                    // Release the old instance only after publishing leave.
                    for sibling in self.sessions.values_mut() {
                        sibling.peer.others.remove(&session.peer.me.instance);
                    }
                    session.bye();
                    let _ = session.signal(LEFT);
                }
                let _ = reply.send(result);
            }
        }
    }

    fn refresh(&mut self) -> Result<()> {
        let now = Instant::now();
        let due = self.next_sweep.is_some_and(|t| now >= t);
        let mut dirty = HashSet::new();
        let mut scopes = HashMap::<Id, (Uuid, bool)>::new();
        let mut retry = false;
        for (sid, writers) in self.abandoned.try_iter() {
            if let Some(s) = self.sessions.get_mut(&sid)
                && s.peer.state.command() == writers.id
            {
                s.abandoned = Some(writers);
            }
        }
        let mut interrupted = false;
        self.sessions.retain(|sid, s| {
            if let Some(writers) = &s.abandoned {
                if s.peer.state.command() != writers.id {
                    s.abandoned = None;
                } else if writers.settled(*sid)
                    && matches!(
                        s.peer.complete(writers.id, Some(&Paths::workspace())),
                        Ok(true)
                    )
                {
                    s.abandoned = None;
                    s.refresh_local();
                    let _ = s.signal(RELEASED);
                } else {
                    retry = true;
                }
            }
            if s.updates.is_closed() && !s.peer.state.busy() {
                if matches!(s.peer.leave(), Ok(true)) {
                    s.bye();
                    let _ = s.signal(LEFT);
                    return false;
                }
                retry = true;
            }
            true
        });
        for (id, s) in &mut self.sessions {
            let key = s.peer.workspace;
            let mut lifecycle = false;
            let mut changed = false;
            let mut incoming = false;
            let mut observe = |value: usize| {
                incoming |= matches!(
                    value,
                    exchange::BUS | exchange::REQUEST | exchange::RESPONSE
                );
                changed |= matches!(value, LEFT | DEAD | JOINED | RELEASED | CLAIMED);
                lifecycle |= matches!(value, LEFT | DEAD | JOINED);
            };
            #[cfg(target_os = "macos")]
            s.listener.drain(&mut observe)?;
            #[cfg(not(target_os = "macos"))]
            s.listener.try_wait(|event| observe(event.id.as_value()))?;
            let r = s.peer.roster()?;
            if r.count > 1 || s.peer.health.uncertain() {
                // Do not enumerate OS nodes on ordinary release wakeups.
                let sweep = lifecycle || due || s.peer.health.uncertain();
                scopes
                    .entry(key)
                    .and_modify(|(_, needed)| *needed |= sweep)
                    .or_insert((*id, sweep));
            }
            if changed || due || !r.ready() || r.count as usize != s.peer.others.len() + 1 {
                dirty.insert(key);
                let joining = r.members[r.position(s.peer.me.instance)?].joining == 1;
                let ready = s.peer.reconcile()?;
                if joining && ready {
                    s.signal(JOINED)?;
                }
                retry |= !ready;
            }
            if incoming || changed || due {
                let _ = s.drain();
            }
        }
        for (&scope, &(id, needed)) in &scopes {
            if !needed {
                continue;
            }
            let result = self.session(id)?.peer.sweep();
            if let Err(ref error) = result {
                eprintln!("Workspace recovery failed: {error:#}");
            }
            interrupted |= matches!(result, Ok(Sweep::Interrupted(_)));
            let healthy = matches!(result, Ok(Sweep::Healthy));
            for session in self
                .sessions
                .values_mut()
                .filter(|s| s.peer.workspace == scope)
            {
                session.peer.health.set_uncertain(!healthy);
            }
            if matches!(result, Ok(Sweep::Retired)) {
                self.session(id)?.signal(LEFT)?;
                retry = true;
            }
        }
        for s in self
            .sessions
            .values()
            .filter(|s| dirty.contains(&s.peer.workspace))
        {
            s.updates
                .send_modify(|revision| *revision = revision.wrapping_add(1));
        }
        if retry {
            self.next_sweep = Some(now + Duration::from_millis(20));
        } else if interrupted {
            self.next_sweep = Some(now + CONTROL_RETRY);
        } else if scopes.is_empty() {
            self.next_sweep = None;
        } else if due || self.next_sweep.is_none() {
            self.next_sweep = Some(now + SWEEP);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn isolate_umask() -> Result<()> {
        // iceoryx2 changes umask while binding Unix datagram listeners. On
        // Linux give only this dedicated thread a private filesystem context:
        // otherwise concurrent file creation and spawned Bash can inherit it.
        // SAFETY: CLONE_FS copies cwd/root/umask, not file descriptors or
        // address space. This thread uses absolute paths and never runs Bash.
        if unsafe { libc::unshare(libc::CLONE_FS) } != 0 {
            return Err(std::io::Error::last_os_error()).context("Isolating IPC umask");
        }
        Ok(())
    }

    fn run(
        mut self,
        mut queue: mpsc::Receiver<Command>,
        ready: oneshot::Sender<Notifier<Control>>,
    ) -> Result<()> {
        #[cfg(target_os = "linux")]
        Self::isolate_umask()?;
        let nonce = Uuid::new_v4().simple();
        let name = format!("fh-ctl/{}/{nonce}", std::process::id());
        // No other process can issue owner commands. A local socket pair
        // avoids two more file-backed services per session on Windows and
        // a process-wide umask change on Darwin. Only peer wakes need IPC.
        let node = NodeBuilder::new()
            .signal_handling_mode(SignalHandlingMode::Disabled)
            .create::<Control>()?;
        let ctl = node
            .service_builder(&name.as_str().try_into()?)
            .event()
            .max_notifiers(1)
            .max_listeners(1)
            .create()?;
        let control = ctl.listener_builder().create()?;
        let wait = node
            .waitset_builder()
            .signal_handling_mode(SignalHandlingMode::Disabled)
            .create()?;
        let _control_guard = wait.attach_notification(&control)?;
        let notifier = ctl.notifier_builder().create()?;
        if ready.send(notifier).is_err() {
            return Ok(());
        }
        loop {
            control.try_wait(|_| {})?;
            self.refresh()?;
            for _ in 0..16 {
                match queue.try_recv() {
                    Ok(command) => self.dispatch(command),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        // All clients are gone. Concurrent exits contend for
                        // the same writer; keep our ports alive until removal.
                        let deadline = Instant::now() + Duration::from_secs(2);
                        self.refresh()?;
                        while self.sessions.values().any(|s| s.abandoned.is_some()) {
                            ensure!(Instant::now() < deadline, "Abandoned writer still active");
                            thread::sleep(Duration::from_millis(5));
                            self.refresh()?;
                        }
                        for s in self.sessions.values_mut() {
                            while !s.peer.leave()? {
                                ensure!(Instant::now() < deadline, "Roster busy on shutdown");
                                thread::sleep(Duration::from_millis(2));
                            }
                            s.bye();
                            let _ = s.signal(LEFT);
                        }
                        return Ok(());
                    }
                }
            }
            if !queue.is_empty() || queue.is_closed() {
                continue;
            }
            // No callback holds a mutable borrow of a port. Drop workspace
            // guards before processing the next batch of joins and leaves.
            let _listeners = self
                .sessions
                .values()
                .map(|s| wait.attach_notification(&s.listener))
                .collect::<Result<Vec<_>, _>>()?;
            let timeout = self.next_sweep.map_or(Duration::MAX, |t| {
                t.saturating_duration_since(Instant::now())
            });
            wait.wait_and_process_once_with_timeout(|_| CallbackProgression::Continue, timeout)?;
        }
    }
}

use std::sync::Arc;
#[derive(Clone)]
struct Worker(Arc<Driver>);
impl std::ops::Deref for Worker {
    type Target = Driver;
    fn deref(&self) -> &Driver {
        &self.0
    }
}
struct Driver {
    queue: Option<mpsc::Sender<Command>>,
    abandon: std::sync::mpsc::Sender<(Uuid, crate::shell::writers::Writers)>,
    notifier: Notifier<Control>,
    handle: Option<thread::JoinHandle<Result<()>>>,
    stopped: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Worker {
    async fn start(home: &FsPath) -> Result<Self> {
        let (abandon, abandoned) = std::sync::mpsc::channel();
        let owner = Owner {
            abandoned,
            home: home.to_path_buf(),
            sessions: HashMap::new(),
            next_sweep: None,
        };
        let (queue, rx) = mpsc::channel(CAPACITY);
        let (ready, waiting) = oneshot::channel();
        let (done, stopped) = std::sync::mpsc::channel();
        let handle = thread::Builder::new()
            .name("freehands-ipc".into())
            .spawn(move || {
                let result = owner.run(rx, ready);
                drop(done);
                result
            })?;
        let Ok(notifier) = waiting.await else {
            join_thread(handle).await.context("Starting IPC worker")?;
            anyhow::bail!("IPC worker exited during startup");
        };
        Ok(Self(Arc::new(Driver {
            abandon,
            queue: Some(queue),
            notifier,
            handle: Some(handle),
            stopped: std::sync::Mutex::new(stopped),
        })))
    }

    fn enqueue(&self, command: Command) -> Result<()> {
        self.queue
            .as_ref()
            .context("Worker stopped")?
            .try_send(command)
            .map_err(|e| anyhow::anyhow!("IPC queue: {e}"))?;
        ensure!(
            self.notifier.notify()? == 1,
            "Missing private control listener"
        );
        Ok(())
    }

    async fn request<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T> {
        let (reply, rx) = oneshot::channel();
        self.enqueue(command(reply))?;
        self.wait_reply(rx).await
    }

    async fn wait_reply<T>(&self, mut rx: oneshot::Receiver<Result<T>>) -> Result<T> {
        // A successful datagram send is not an acknowledgement. Retry only
        // the private wake, never the command (especially not an admission).
        loop {
            match tokio::time::timeout(CONTROL_RETRY, &mut rx).await {
                Ok(result) => return result.context("Peer worker disconnected")?,
                Err(_) => {
                    self.notifier.notify()?;
                }
            }
        }
    }

    #[cfg(test)]
    async fn shutdown(self) -> Result<()> {
        let mut driver = Arc::into_inner(self.0).context("Worker clients remain")?;
        tokio::task::spawn_blocking(move || driver.stop()).await?
    }
}

async fn join_thread(thread: thread::JoinHandle<Result<()>>) -> Result<()> {
    tokio::task::spawn_blocking(move || thread.join())
        .await?
        .map_err(|_| anyhow::anyhow!("IPC worker panicked"))?
}

impl Driver {
    fn stop(&mut self) -> Result<()> {
        let Some(thread) = self.handle.take() else {
            return Ok(());
        };
        if self.queue.take().is_some() {
            let _ = self.notifier.notify();
        }
        // Solo workers sleep indefinitely. Only the closing client retries
        // the hint. A disconnected channel also covers a panicking worker.
        let stopped = self
            .stopped
            .get_mut()
            .map_err(|_| anyhow::anyhow!("IPC shutdown receiver poisoned"))?;
        // On Windows an in-progress open can hold the lifecycle lock
        // through JOIN_TIMEOUT. Do not detach a closing owner sooner.
        let deadline = Instant::now()
            + Duration::from_secs(6)
            + if cfg!(windows) {
                JOIN_TIMEOUT
            } else {
                Duration::ZERO
            };
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            stopped.recv_timeout(CONTROL_RETRY)
        {
            ensure!(
                Instant::now() < deadline,
                "IPC shutdown was not acknowledged"
            );
            let _ = self.notifier.notify();
        }
        thread
            .join()
            .map_err(|_| anyhow::anyhow!("IPC worker panicked"))?
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        // Complete resource destruction before the same session reopens.
        if let Err(e) = self.stop() {
            eprintln!("Cannot confirm peer shutdown: {e}");
        }
    }
}

#[cfg(test)]
mod tests;
