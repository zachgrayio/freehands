//! Send before signaling. A notification is a hint to drain, never a message count.
use super::{Id, Ipc, Participant, Session, Uuid, watch};
use crate::peer::{
    Peer, PeerView,
    bus::{self, Envelope, Message, Snapshot},
    state::{Member, PeerState},
};
use anyhow::{Context, Result};
use iceoryx2::pending_response::PendingResponse;
use iceoryx2::{
    port::{publisher::Publisher, server::Server, subscriber::Subscriber},
    prelude::*,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub(super) const BUS: usize = 1;
pub(in crate::peer) const REQUEST: usize = 2;
pub(super) const RESPONSE: usize = 4;
const MAX_SAMPLE: usize = 16384;

// At most one outstanding refresh per remote. The worker must keep servicing
// other peers (including same-process servers) while requests are in flight.
struct Refresh {
    id: Id,
    deadline: Instant,
    pending: PendingResponse<Ipc, [u8], (), [u8], ()>,
}
#[derive(Default)]
struct Remote {
    incomplete: bool,
    refresh: Option<Refresh>,
    seq: u64,
    info: Snapshot,
    notes: Vec<String>,
}
pub(super) struct Exchange {
    tx: Publisher<Ipc, [u8], ()>,
    rx: Subscriber<Ipc, [u8], ()>,
    server: Server<Ipc, [u8], (), [u8], ()>,
    pub view: watch::Sender<PeerView>,
    seq: u64,
    join: Id,
    joined_at: u64,
    info: Snapshot,
    edits: Vec<String>,
    excerpts: Vec<String>,
    cache: HashMap<Id, Remote>,
}

pub(in crate::peer) enum Update {
    Status(Snapshot, Vec<String>),
    Edited(Vec<String>, String, String, String),
    Say(Option<Id>, String),
    Activity(String),
    #[cfg(test)]
    Burst(String),
}

impl Exchange {
    pub fn open(p: &Participant, sid: Uuid) -> Result<Self> {
        let align = Alignment::new(16).context("invalid alignment")?;
        let bus = p
            .node
            .service_builder(&format!("{}/bus", p.scope).as_str().try_into()?)
            .publish_subscribe::<[u8]>()
            .payload_alignment(align)
            .max_nodes(24)
            .max_subscribers(16)
            .max_publishers(24)
            .subscriber_max_borrowed_samples(1)
            .enable_safe_overflow(true)
            .open_or_create()?;
        // Keep both generations on one bus. Sequence gaps on a smaller
        // buffer use the same snapshot refresh as any other overflow.
        let capacity = bus.static_config().subscriber_max_buffer_size();
        anyhow::ensure!(capacity >= 8, "Unsupported peer bus capacity: {capacity}");
        let rx = bus.subscriber_builder().buffer_size(capacity).create()?;
        let tx = bus
            .publisher_builder()
            .initial_max_slice_len(MAX_SAMPLE)
            .max_loaned_samples(1)
            .create()?;
        let rpc = p
            .node
            .service_builder(&format!("{}/p/{sid}", p.scope).as_str().try_into()?)
            .request_response::<[u8], [u8]>()
            .request_payload_alignment(align)
            .response_payload_alignment(align)
            .max_nodes(24)
            .max_clients(20)
            .max_servers(1)
            .max_response_buffer_size(1)
            .max_active_requests_per_client(1)
            .max_borrowed_responses_per_pending_response(1)
            .enable_safe_overflow_for_responses(true)
            .create()?;
        let server = rpc
            .server_builder()
            .initial_max_slice_len(32768)
            .max_loaned_responses_per_request(1)
            .create()?;
        Ok(Self {
            tx,
            rx,
            server,
            seq: 0,
            join: *Uuid::new_v4().as_bytes(),
            joined_at: 0,
            info: Snapshot::default(),
            edits: vec![],
            excerpts: vec![],
            cache: HashMap::new(),
            view: watch::channel(PeerView::default()).0,
        })
    }
}
fn participant(m: &Member, info: &Snapshot, state: Option<&PeerState>, notes: &[String]) -> Peer {
    Peer {
        id: Uuid::from_bytes(m.session).to_string(),
        instance: Uuid::from_bytes(m.instance).to_string(),
        title: info.title.clone(),
        phase: info.phase.clone(),
        task: info.task.clone(),
        markdown: info.outbox_md.clone().unwrap_or_default(),
        paths: state.map(PeerState::paths).unwrap_or_default(),
        edited: info.edited.clone(),
        notes: notes.to_vec(),
        generation: state.map_or(0, PeerState::generation),
    }
}

impl Session {
    fn envelope(&self, kind: Message) -> Envelope {
        Envelope {
            workspace: self.peer.workspace,
            session: self.peer.me.session,
            instance: self.peer.me.instance,
            seq: self.exchange.seq,
            kind,
        }
    }
    fn broadcast(&mut self, kind: Message) -> Result<()> {
        self.exchange.seq = self
            .exchange
            .seq
            .checked_add(1)
            .context("peer sequence overflow")?;
        let data = bus::encode(&self.envelope(kind))?;
        let mut sample = self.exchange.tx.loan_slice(data.len())?;
        sample.payload_mut().copy_from_slice(&data);
        sample.send()?;
        self.signal(BUS)
    }
    pub(super) fn hello(&mut self, reply_to: Option<Id>) -> Result<()> {
        let epoch = self.peer.roster()?.epoch;
        if reply_to.is_none() {
            self.exchange.joined_at = epoch;
        }
        self.broadcast(Message::Hello {
            join: self.exchange.join,
            reply_to,
            epoch,
            generation: self.peer.state.generation(),
            snapshot: self.exchange.info.clone(),
        })
    }
    pub(super) fn update(&mut self, change: Update) -> Result<()> {
        let msg = match change {
            Update::Activity(phase) => {
                if self.exchange.info.phase == phase {
                    return Ok(());
                }
                self.exchange.info.phase = phase;
                let mut status = self.exchange.info.clone();
                status.outbox_md = None;
                Message::Status(status)
            }
            Update::Status(mut status, excerpts) => {
                self.exchange.excerpts = excerpts;
                status.edited.clone_from(&self.exchange.info.edited);
                if self.exchange.info == status {
                    return Ok(());
                }
                let old = std::mem::replace(&mut self.exchange.info, status.clone());
                if status.outbox_md == old.outbox_md {
                    status.outbox_md = None;
                }
                Message::Status(status)
            }
            Update::Edited(files, before, after, summary) => {
                self.exchange.info.edited.clone_from(&files);
                if !before.is_empty() && !after.is_empty() {
                    let edits = &mut self.exchange.edits;
                    if edits.len() == 8 {
                        edits.remove(0);
                    }
                    edits.push(format!("{before} {after}"));
                }
                Message::Edited {
                    files,
                    before,
                    after,
                    summary,
                    epoch: self.peer.roster()?.epoch,
                    generation: self.peer.state.generation(),
                }
            }
            #[cfg(test)]
            Update::Burst(plan) => {
                // Outrun even a 32-sample subscriber on this same worker.
                let mut status = self.exchange.info.clone();
                status.outbox_md = Some(plan);
                for i in 0..48 {
                    status.phase = format!("burst-{i}");
                    self.update(Update::Status(status.clone(), vec!["private".into()]))?;
                }
                return Ok(());
            }
            Update::Say(to, text) => Message::Note { to, text },
        };
        self.publish_local(matches!(msg, Message::Edited { .. }));
        self.broadcast(msg)
    }

    // Our own bus messages are discarded. Publish the authoritative gate
    // state directly, without waiting for a remote wakeup or roster sweep.
    pub(super) fn refresh_local(&self) {
        self.publish_local(false);
    }
    fn publish_local(&self, edited: bool) {
        let local = participant(
            &self.peer.me,
            &self.exchange.info,
            Some(&self.peer.state),
            &[],
        );
        self.exchange.view.send_if_modified(|v| {
            if !edited && v.local == local {
                return false;
            }
            v.publish_plan(&local.id, &local.markdown);
            v.history.locks(Some(&v.local), Some(&local));
            if edited {
                v.history.edited(&local.id, &local.edited);
            }
            v.own.clone_from(&local.markdown);
            v.local = local;
            true
        });
    }

    pub(super) fn bye(&mut self) {
        let _ = self.broadcast(Message::Bye { reason: None });
    }
    pub(super) fn drain(&mut self) -> Result<()> {
        let me = self.peer.me.instance;
        let r = self.peer.roster()?;
        while let Some(sample) = self.exchange.rx.receive()? {
            let Ok(frame) = bus::receive(sample.payload(), self.peer.workspace, me, false) else {
                continue;
            };
            drop(sample);
            if frame.instance == me
                || !r
                    .entries()
                    .iter()
                    .any(|m| m.instance == frame.instance && m.session == frame.session)
            {
                continue;
            }
            let remote = self.exchange.cache.entry(frame.instance).or_default();
            if remote.seq >= frame.seq {
                continue;
            }
            // History may contain an earlier session's handoffs. Only a fresh
            // introduction or a targeted refresh establishes our baseline.
            if let Message::Hello {
                epoch, reply_to, ..
            } = &frame.kind
            {
                if *epoch < self.exchange.joined_at
                    || reply_to.is_some_and(|id| id != self.exchange.join)
                {
                    if remote.seq > 0 && frame.seq == remote.seq + 1 {
                        remote.seq = frame.seq;
                    }
                    continue;
                }
            } else if remote.seq == 0 {
                remote.incomplete = true;
                continue;
            }
            if frame.seq != remote.seq + 1 && !matches!(frame.kind, Message::Hello { .. }) {
                remote.info = Snapshot::default();
                remote.incomplete = true;
            }
            remote.seq = frame.seq;
            // Capture each accepted publication, not only the last status in a drain.
            match &frame.kind {
                Message::Status(snapshot) | Message::Hello { snapshot, .. } => {
                    if let Some(plan) = &snapshot.outbox_md {
                        self.exchange.view.send_if_modified(|v| {
                            v.publish_plan(&Uuid::from_bytes(frame.session).to_string(), plan)
                        });
                    }
                }
                Message::Edited { files, .. } if !files.is_empty() => {
                    self.exchange.view.send_modify(|v| {
                        v.history
                            .edited(&Uuid::from_bytes(frame.session).to_string(), files)
                    });
                }
                _ => (),
            }
            match frame.kind {
                Message::Hello {
                    join,
                    reply_to,
                    snapshot,
                    ..
                } => {
                    remote.info = snapshot;
                    remote.incomplete = false;
                    remote.refresh = None;
                    if reply_to.is_none() {
                        self.hello(Some(join))?;
                    }
                }
                Message::Status(mut snapshot) => {
                    if snapshot.outbox_md.is_none() {
                        snapshot.outbox_md = remote.info.outbox_md.take();
                    } else {
                        remote.incomplete = false;
                        remote.refresh = None;
                    }
                    remote.info = snapshot;
                }
                Message::Edited { files, .. } => remote.info.edited = files,
                Message::Note { to, text } if to.is_none_or(|id| id == me) => {
                    if remote.notes.len() >= 8 {
                        remote.notes.remove(0);
                    }
                    remote.notes.push(text);
                }
                _ => (),
            }
        }
        while let Some(req) = self.exchange.server.receive()? {
            let Ok(e) = bus::receive(req.payload(), self.peer.workspace, me, true) else {
                continue;
            };
            let (request, include_recent) = match e.kind {
                Message::ContextReq {
                    request,
                    include_recent,
                    ..
                } => (request, include_recent),
                Message::Relay {
                    request, to, text, ..
                } if !text.is_empty() && text.len() <= 1024 => {
                    self.update(Update::Say(to, text))?;
                    (request, false)
                }
                _ => continue,
            };
            let x = &self.exchange;
            let response = self.envelope(Message::ContextRes {
                request,
                target: e.instance,
                epoch: r.epoch,
                generation: self.peer.state.generation(),
                latest_seq: x.seq,
                snapshot: x.info.clone(),
                active_paths: self.peer.state.paths(),
                notes: x.edits.clone(),
                excerpts: if include_recent && x.info.share_transcript {
                    x.excerpts.clone()
                } else {
                    vec![]
                },
            });
            let data = bus::encode(&response)?;
            if let Ok(mut reply) = req.loan_slice(data.len()) {
                reply.payload_mut().copy_from_slice(&data);
                if reply.send().is_ok() {
                    let _ = self.signal(RESPONSE);
                }
            }
        }
        for m in r.entries().iter().filter(|m| m.instance != me) {
            if self
                .exchange
                .cache
                .get(&m.instance)
                .is_none_or(|x| x.incomplete || x.seq == 0)
            {
                // Departure, a busy endpoint or a dropped wake is not a
                // membership decision. Retry on a later event or sweep.
                let _ = self.repair(m.instance, m.session);
            }
        }
        self.refresh_view()
    }

    fn repair(&mut self, instance: Id, session: Id) -> Result<()> {
        let remote = self.exchange.cache.entry(instance).or_default();
        if let Some(refresh) = remote.refresh.take() {
            if let Some(reply) = refresh.pending.receive()? {
                let e = bus::receive(
                    reply.payload(),
                    self.peer.workspace,
                    self.peer.me.instance,
                    true,
                )?;
                if e.instance == instance
                    && e.session == session
                    && let Message::ContextRes {
                        request,
                        latest_seq,
                        snapshot,
                        ..
                    } = e.kind
                    && request == refresh.id
                    && latest_seq == e.seq
                    && latest_seq >= remote.seq
                {
                    // Do not skip queued directed notes by advancing the bus
                    // watermark beyond the last sample actually consumed.
                    if remote.seq == 0 {
                        remote.seq = latest_seq;
                    }
                    if let Some(plan) = &snapshot.outbox_md {
                        self.exchange.view.send_if_modified(|v| {
                            v.publish_plan(&Uuid::from_bytes(session).to_string(), plan)
                        });
                    }
                    remote.info = snapshot;
                    remote.incomplete = false;
                    return Ok(());
                }
            } else if Instant::now() < refresh.deadline {
                remote.refresh = Some(refresh);
                return Ok(());
            }
        }
        let sid = Uuid::from_bytes(session);
        let client = self
            .peer
            .node
            .service_builder(&format!("{}/p/{sid}", self.peer.scope).as_str().try_into()?)
            .request_response::<[u8], [u8]>()
            .open()?
            .client_builder()
            .initial_max_slice_len(512)
            .create()?;
        let id = *Uuid::new_v4().as_bytes();
        let bytes = bus::encode(&self.envelope(Message::ContextReq {
            request: id,
            target: instance,
            include_recent: false,
        }))?;
        let mut loan = client.loan_slice(bytes.len())?;
        loan.payload_mut().copy_from_slice(&bytes);
        self.exchange.cache.entry(instance).or_default().refresh = Some(Refresh {
            id,
            deadline: Instant::now() + Duration::from_secs(2),
            pending: loan.send()?,
        });
        self.signal(REQUEST)
    }
    pub(super) fn refresh_view(&mut self) -> Result<()> {
        let r = self.peer.roster()?;
        self.exchange
            .cache
            .retain(|k, _| r.entries().iter().any(|m| m.instance == *k));
        let mut peers = vec![];
        for m in r
            .entries()
            .iter()
            .filter(|m| m.instance != self.peer.me.instance)
        {
            let state = self.peer.peer(&r, m).ok();
            let remote = self.exchange.cache.entry(m.instance).or_default();
            peers.push(participant(m, &remote.info, state.as_ref(), &remote.notes));
        }
        peers.sort_by(|a, b| a.id.cmp(&b.id));
        self.exchange.view.send_if_modified(|v| {
            if v.peers == peers {
                return false;
            }
            for peer in &peers {
                let old = v.peers.iter().find(|p| p.instance == peer.instance);
                v.history.locks(old, Some(peer));
            }
            for old in &v.peers {
                if (old.generation > 0 || !old.edited.is_empty() || !old.paths.is_empty())
                    && !peers.iter().any(|p| p.instance == old.instance)
                {
                    v.history.locks(Some(old), None);
                    if v.departures.len() == 16 {
                        v.departures.remove(0);
                    }
                    v.departures.push((old.instance.clone(), old.id.clone()));
                }
            }
            v.peers = peers;
            true
        });
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn rolling_upgrade_uses_existing_bus_until_last_peer_leaves() -> Result<()> {
    let home = tempfile::tempdir()?;
    let node = Participant::open(home.path(), home.path(), Uuid::new_v4())?;
    let name = format!("{}/bus", node.scope).as_str().try_into()?;
    {
        // Previous versions used eight receive slots and no publisher history.
        let legacy = node
            .node
            .service_builder(&name)
            .publish_subscribe::<[u8]>()
            .payload_alignment(Alignment::new(16).context("alignment")?)
            .max_nodes(24)
            .max_subscribers(16)
            .max_publishers(24)
            .history_size(0)
            .subscriber_max_buffer_size(8)
            .subscriber_max_borrowed_samples(1)
            .enable_safe_overflow(true)
            .create()?;
        let subscriber = legacy.subscriber_builder().buffer_size(8).create()?;
        let joined = Exchange::open(&node, Uuid::new_v4())?;
        assert_eq!(joined.rx.buffer_size(), 8);
        let mut send = joined.tx.loan_slice(4)?;
        send.payload_mut().copy_from_slice(b"plan");
        send.send()?;
        assert_eq!(
            subscriber.receive()?.context("missing plan")?.payload(),
            b"plan"
        );
    }
    let current = Exchange::open(&node, Uuid::new_v4())?;
    assert_eq!(current.rx.buffer_size(), 32);
    let bus = node
        .node
        .service_builder(&name)
        .publish_subscribe::<[u8]>()
        .payload_alignment(Alignment::new(16).context("alignment")?)
        .history_size(32)
        .subscriber_max_buffer_size(32)
        .open()?;
    // An old client can still join the new service.
    let _old = bus.subscriber_builder().buffer_size(8).create()?;
    Ok(())
}
