//! Worker-owned admission transactions. The roster writer never escapes this
//! module. Open ports before taking it; never wait for a peer while holding it.
use super::{Board, Ipc, named_node, open_roster};
use crate::peer::{
    paths::Paths,
    state::{Decision, Member, Observation, PROTOCOL, PeerState, Rejection, Roster},
};
use anyhow::{Context, Result, ensure};
use iceoryx2::{
    node::NodeView,
    port::{
        reader::EntryHandle,
        writer::{EntryHandleMut, WriterCreateError},
    },
    prelude::*,
};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path as FsPath};
use uuid::Uuid;

mod recovery;
pub(in crate::peer) mod worker;

type Id = [u8; 16];
type View<T> = EntryHandle<Ipc, u8, T>;
type Producer<T> = EntryHandleMut<Ipc, u8, T>;

/// Immutable for the lifetime of the model request. Never refreshed on wake.
#[derive(Clone)]
pub(in crate::peer) struct Watermark {
    owner: Id,
    epoch: u64,
    retired_generations: u64,
    others: Vec<Observation>,
    policy: Policy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Policy {
    FixedRoster,
    Tool,
}

impl Watermark {
    // Lifecycle and restore operations must keep their original roster.
    pub(in crate::peer) fn for_tools(mut self) -> Self {
        self.policy = Policy::Tool;
        self
    }

    fn validate(&self, roster: &Roster, owner: Id) -> Result<(), Rejection> {
        if owner != self.owner {
            return Err(Rejection::OwnerChanged);
        }
        if self.epoch < roster.last_recovery_epoch {
            return Err(Rejection::Recovery);
        }
        if self.epoch == roster.epoch {
            if self.others.len() + 1 != usize::from(roster.count) {
                return Err(Rejection::MembershipChanged);
            }
            return Ok(());
        }
        if self.policy == Policy::FixedRoster || self.epoch > roster.epoch {
            return Err(Rejection::MembershipChanged);
        }
        // A departing peer can only add generations. A larger actual sum
        // therefore catches *any* unobserved work, even a writer that joined
        // and left entirely during inference. Never refresh on retry.
        let mut expected = self.retired_generations;
        for old in &self.others {
            if !roster.entries().iter().any(|m| m.instance == old.instance) {
                expected = expected
                    .checked_add(old.generation)
                    .ok_or(Rejection::DepartedWriter)?;
            }
        }
        if expected != roster.retired_generations {
            return Err(Rejection::DepartedWriter);
        }
        Ok(())
    }

    pub fn alone(&self) -> bool {
        self.others.is_empty()
    }
}

struct Gate {
    roster: Roster,
    writer: Producer<Roster>,
}

impl Gate {
    fn publish(mut self) -> Result<()> {
        self.roster.revision = self
            .roster
            .revision
            .checked_add(1)
            .context("Roster revision overflow")?;
        self.writer.update_with_copy(self.roster);
        Ok(())
    }
}

impl Roster {
    fn entries(&self) -> &[Member] {
        &self.members[..usize::from(self.count)]
    }

    fn validate(&self, workspace: Id) -> Result<()> {
        ensure!(
            self.version == PROTOCOL && self.workspace == workspace,
            "Incompatible roster"
        );
        ensure!(
            usize::from(self.count) <= self.members.len(),
            "Invalid roster size"
        );
        for (i, m) in self.entries().iter().enumerate() {
            ensure!(
                matches!((m.joining, m.active), (0, 1 | 2) | (1, 0)),
                "Invalid membership"
            );
            ensure!(
                self.members[..i]
                    .iter()
                    .all(|p| p.session != m.session && p.instance != m.instance),
                "Duplicate member"
            );
        }
        Ok(())
    }

    fn position(&self, instance: Id) -> Result<usize> {
        self.entries()
            .iter()
            .position(|m| m.instance == instance)
            .context("Instance not in roster")
    }

    fn advance(&mut self) -> Result<()> {
        self.epoch = self
            .epoch
            .checked_add(1)
            .context("Membership epoch overflow")?;
        for member in &mut self.members[..usize::from(self.count)] {
            // A removal fence survives other sessions leaving the checkout.
            if member.active == 2 {
                continue;
            }
            member.joining = 1;
            member.active = 0;
        }
        Ok(())
    }

    fn remove(&mut self, i: usize) -> Result<()> {
        self.count -= 1;
        self.members[i] = self.members[usize::from(self.count)];
        self.members[usize::from(self.count)] = Member::default();
        self.advance()
    }

    fn ready(&self) -> bool {
        self.entries().iter().all(|m| m.active != 0)
    }
}

/// One owner on the process worker; all dispatch and completion commands for
/// this session are serialized there. Entry handles keep their ports alive.
pub(super) struct Participant {
    scope: String,
    home: std::path::PathBuf,
    root: std::path::PathBuf,
    workspace: Id,
    me: Member,
    state: PeerState,
    output: Option<Producer<PeerState>>,
    others: HashMap<Id, View<PeerState>>,
    health: recovery::Health,
    view: View<Roster>,
    board: Board,
    #[cfg(unix)]
    owner: crate::shell::writers::Owner,
    node: Node<Ipc>,
}

impl Participant {
    pub fn open(home: &FsPath, resolved: &FsPath, sid: Uuid) -> Result<Self> {
        let hash = Sha256::digest(resolved.to_str().context("Invalid workspace path")?);
        let workspace: Id = hash[..16].try_into()?;
        let scope = format!("fh/{:016x}", u64::from_be_bytes(hash[..8].try_into()?));
        let node = named_node(home, &format!("{scope}/{sid}"))?;
        let me = Member {
            session: *sid.as_bytes(),
            instance: node.id().value().to_be_bytes(),
            ..Member::default()
        };
        let state = PeerState::idle(workspace, me.session, me.instance, 0);
        let name = format!("{scope}/roster").as_str().try_into()?;
        // Preserve Windows preflight even when the descriptor itself is gone.
        #[cfg(windows)]
        let vacant = recovery::recover_last_owner(&node, &scope, home, resolved)
            .context("Checking previous Windows roster owner")?;
        #[cfg(windows)]
        let recover = || Ok(vacant);
        #[cfg(unix)]
        let recover = || recovery::recover_last_owner(&node, &scope, home, resolved);
        let board = open_roster(&node, &name, workspace, recover)?;
        let view = board.reader_builder().create()?.entry::<Roster>(&0)?;
        let mut this = Self {
            scope,
            home: home.into(),
            root: resolved.into(),
            workspace,
            me,
            state,
            output: None,
            others: HashMap::new(),
            health: recovery::Health::default(),
            view,
            board,
            #[cfg(unix)]
            owner: crate::shell::writers::Owner::new(me.instance)?,
            node,
        };
        // Keep the old state boards pinned through explicit crash cleanup,
        // even when reopening the crashed session itself.
        this.recover_before_join()
            .context("Checking roster before join")?;
        let own = this
            .node
            .service_builder(&format!("{}/s/{sid}", this.scope).as_str().try_into()?)
            .blackboard_creator::<u8>()
            .max_readers(16)
            .max_nodes(24)
            .add(0, state)
            .create()?;
        let output = own.writer_builder().create()?.entry::<PeerState>(&0)?;
        this.output = Some(output);
        Ok(this)
    }

    fn roster(&self) -> Result<Roster> {
        let r = *self.view.get();
        r.validate(self.workspace)?;
        Ok(r)
    }

    // Busy is retryable, a leaked mutable entry or incompatible roster is not.
    fn try_gate(&self) -> Result<Option<Gate>> {
        let slot = match self.board.writer_builder().create() {
            Ok(w) => w,
            Err(WriterCreateError::ExceedsMaxSupportedWriters) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let writer = slot
            .entry::<Roster>(&0)
            .context("Roster producer unavailable")?;
        Ok(Some(Gate {
            roster: self.roster()?,
            writer,
        }))
    }

    fn publish(&mut self, state: PeerState) {
        #[cfg(unix)]
        self.owner.publish(state.command());
        self.output
            .as_ref()
            .expect("registered participant")
            .update_with_copy(state);
        self.state = state;
    }

    /// Run outside the gate. Only the roster grants admission; a node that is
    /// still constructing its ports must register before it can dispatch.
    fn live(&self) -> Result<Option<HashMap<Id, String>>> {
        let mut live = HashMap::new();
        let mut uncertain = false;
        Node::<Ipc>::list(self.node.config(), |n| {
            match n {
                NodeState::Alive(a) => {
                    if let Some(details) = a.details() {
                        live.insert(
                            a.id().value().to_be_bytes(),
                            details.name().as_str().to_owned(),
                        );
                    } else {
                        uncertain = true;
                    }
                }
                NodeState::Dead(_) => (),
                NodeState::Inaccessible(_) | NodeState::Undefined(_) => uncertain = true,
            }
            CallbackProgression::Continue
        })?;
        Ok((!uncertain).then_some(live))
    }

    /// Start an epoch. No writes until every owner has published its state for
    /// this epoch. A completed solo dispatch is never resurrected by a join.
    pub fn register(&mut self) -> Result<bool> {
        let Some(live) = self.live()? else {
            return Ok(false);
        };
        self.register_live(&live)
    }

    fn register_live(&mut self, live: &HashMap<Id, String>) -> Result<bool> {
        let Some(mut gate) = self.try_gate()? else {
            return Ok(false);
        };
        let r = &mut gate.roster;
        // A node is visible before it registers. Concurrent joins need not
        // invalidate each other's OS scans: validate the *current* roster by
        // physical instance and session below. An unseen instance forces a
        // rescan. No command is admitted here; all peers must still ack the
        // new epoch, and admission still checks the request's watermark.
        ensure!(
            r.entries()
                .iter()
                .all(|m| m.session != self.me.session && m.instance != self.me.instance),
            "Duplicate session"
        );
        for m in r.entries().iter().chain([&self.me]) {
            let expected = format!("{}/{}", self.scope, Uuid::from_bytes(m.session));
            let Some(name) = live.get(&m.instance) else {
                return Ok(false);
            };
            ensure!(name == &expected, "Wrong peer identity");
        }
        ensure!(
            r.entries().iter().all(|m| m.active != 2),
            "Checkout is being removed"
        );
        let i = usize::from(r.count);
        *r.members.get_mut(i).context("Roster full")? = self.me;
        r.count += 1;
        r.advance()?;
        self.acknowledge(gate, i)?;
        Ok(true)
    }

    fn acknowledge(&mut self, mut gate: Gate, i: usize) -> Result<()> {
        self.publish(self.state.for_epoch(gate.roster.epoch)?);
        let slot = &mut gate.roster.members[i];
        slot.joining = 0;
        slot.active = 1;
        gate.publish()
    }

    /// Rebuild the reader cache outside the gate. Key by physical instance,
    /// not the resumable session ID. A racing change requires another pass.
    pub fn reconcile(&mut self) -> Result<bool> {
        let r = self.roster()?;
        let i = r.position(self.me.instance)?;
        if !self.current_readers(&r)? {
            return Ok(false);
        }
        if r.members[i].joining == 1 {
            let Some(gate) = self.try_gate()? else {
                return Ok(false);
            };
            if gate.roster.revision != r.revision {
                return Ok(false);
            }
            self.acknowledge(gate, i)?;
        }
        let current = self.roster()?;
        Ok(current.epoch == r.epoch && current.ready())
    }

    // A peer can publish leave and close its state board between the
    // roster read and open. Only discard errors for a superseded epoch;
    // never acknowledge a missing board or skip recovery evidence.
    fn current_readers(&mut self, r: &Roster) -> Result<bool> {
        match self.readers(r) {
            Ok(()) => Ok(true),
            Err(_) if self.roster()?.epoch != r.epoch => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn readers(&mut self, r: &Roster) -> Result<()> {
        self.others.retain(|id, _| r.position(*id).is_ok());
        for peer in r
            .entries()
            .iter()
            .filter(|p| p.instance != self.me.instance)
        {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                self.others.entry(peer.instance)
            {
                let name = format!("{}/s/{}", self.scope, Uuid::from_bytes(peer.session));
                let board = self
                    .node
                    .service_builder(&name.as_str().try_into()?)
                    .blackboard_opener::<u8>()
                    .open()?;
                slot.insert(board.reader_builder().create()?.entry::<PeerState>(&0)?);
            }
        }
        Ok(())
    }

    fn peer(&self, r: &Roster, member: &Member) -> Result<PeerState> {
        let state = *self
            .others
            .get(&member.instance)
            .context("Missing peer reader")?
            .get();
        state.validate(r, member)?;
        Ok(state)
    }

    pub fn observe(&self) -> Result<Watermark> {
        let r = self.roster()?;
        r.position(self.me.instance)?;
        ensure!(r.ready(), "Membership transition pending");
        let mut others = Vec::with_capacity(usize::from(r.count) - 1);
        for m in r
            .entries()
            .iter()
            .filter(|p| p.instance != self.me.instance)
        {
            others.push(self.peer(&r, m)?.observe());
        }
        ensure!(
            self.roster()?.revision == r.revision,
            "Membership changed during observation"
        );
        Ok(Watermark {
            owner: self.me.instance,
            epoch: r.epoch,
            retired_generations: r.retired_generations,
            others,
            policy: Policy::FixedRoster,
        })
    }

    /// Publish the requested write paths even when alone: a peer joining
    /// mid-command must see the claim, but can still edit disjoint files.
    pub fn admit(&mut self, seen: &Watermark, command: u64, paths: Paths) -> Result<Decision> {
        if self.health.uncertain() {
            return Ok(Decision::Wait);
        }
        let paths = PeerState::fit(paths);
        let Some(gate) = self.try_gate()? else {
            return Ok(Decision::Wait);
        };
        let r = &gate.roster;
        r.position(self.me.instance)?;
        if let Err(reason) = seen.validate(r, self.me.instance) {
            return Ok(Decision::Conflict(reason));
        }
        if !r.ready() {
            return Ok(Decision::Wait);
        }
        let mut wait = false;
        let revalidated = seen.epoch != r.epoch;
        for m in r
            .entries()
            .iter()
            .filter(|p| p.instance != self.me.instance)
        {
            // A newly joined instance starts at generation zero. Check its
            // entire history, not just changes since membership settled.
            let observation = match seen.others.iter().find(|o| o.instance == m.instance) {
                Some(old) => *old,
                None if seen.epoch != r.epoch => Observation {
                    instance: m.instance,
                    generation: 0,
                },
                None => return Ok(Decision::Conflict(Rejection::MembershipChanged)),
            };
            match self.peer(r, m)?.check(observation, &paths) {
                conflict @ Decision::Conflict(_) => return Ok(conflict),
                Decision::Wait => wait = true,
                Decision::Clear | Decision::Revalidated => (),
            }
        }
        if wait {
            return Ok(Decision::Wait);
        }
        self.publish(self.state.begin(command, &paths)?);
        Ok(if revalidated {
            Decision::Revalidated
        } else {
            Decision::Clear
        })
    }

    pub fn complete(&mut self, command: u64, changes: Option<&Paths>) -> Result<bool> {
        let next = self.state.complete(command, changes)?;
        let Some(gate) = self.try_gate()? else {
            return Ok(false);
        };
        gate.roster.position(self.me.instance)?;
        self.publish(next);
        drop(gate);
        Ok(true)
    }

    // The fence is owned by the lifecycle participant. Removal from the
    // roster also clears it. Check live nodes (including pending joins) outside
    // the gate, then recheck authoritative membership under the writer.
    fn fence(&mut self, own: Option<Uuid>) -> Result<()> {
        ensure!(self.state.busy(), "Removal requires workspace admission");
        let prefix = format!("{}/", self.scope);
        let allowed = |id: Uuid| id.as_bytes() == &self.me.session || Some(id) == own;
        let live = self
            .live()?
            .context("Cannot verify live Freehands sessions")?;
        for name in live.values() {
            if let Some(s) = name.strip_prefix(&prefix) {
                ensure!(
                    allowed(Uuid::parse_str(s)?),
                    "Another Freehands session is active in the worktree"
                );
            }
        }
        let mut gate = self.try_gate()?.context("Removal gate busy")?;
        let r = &mut gate.roster;
        ensure!(
            r.entries()
                .iter()
                .all(|m| allowed(Uuid::from_bytes(m.session))),
            "Worktree in use by Freehands"
        );
        let i = r.position(self.me.instance)?;
        r.members[i].active = 2;
        r.members[i].joining = 0;
        gate.publish()
    }

    pub fn leave(&mut self) -> Result<bool> {
        ensure!(
            !self.state.busy(),
            "Cannot depart before command settlement"
        );
        let Some(mut gate) = self.try_gate()? else {
            return Ok(false);
        };
        let i = gate.roster.position(self.me.instance)?;
        gate.roster.retired_generations = gate
            .roster
            .retired_generations
            .checked_add(self.state.generation())
            .context("Retired generation overflow")?;
        gate.roster.remove(i)?;
        gate.publish()?;
        self.others.clear();
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
