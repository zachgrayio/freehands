//! Never clean away a dead writer's monitor before proving its command
//! quiescent. A missing node, an elapsed timeout or a failed OS probe is not
//! evidence. Only the successful cleaner can retire that physical instance.
use super::{Id, Ipc, Member, Participant, Roster, Uuid};
use crate::{session::undo::Snapshots, shell::writers};
use anyhow::{Context, Result, ensure};
use iceoryx2::{node::NodeView, prelude::*};
use std::{
    collections::{HashMap, HashSet},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Health {
    uncertain: bool,
    cleaned: HashSet<Id>,
    verified: HashMap<Id, u64>,
    checking: Option<(Id, u64, thread::JoinHandle<Result<()>>)>,
}

impl Health {
    pub(super) fn set_uncertain(&mut self, value: bool) {
        self.uncertain = value;
    }
    pub(super) fn uncertain(&self) -> bool {
        self.uncertain
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Sweep {
    Healthy,
    Retry,
    Retired,
    Interrupted(Id),
}

// Iceoryx maps CleaningUp to Dead. On Windows, F_GETLK itself briefly
// locks the owner file, so two concurrent probes can produce that result
// for a live peer. Recheck only suspects, by physical ID, before touching
// writer state or asking the cleaner. Cleanup success is still mandatory.
pub(super) fn confirmed_dead(
    node: &Node<Ipc>,
    suspect: &iceoryx2::node::DeadNodeView<Ipc>,
) -> Result<bool> {
    match Node::<Ipc>::state_of(node.config(), *suspect.id())? {
        Some(NodeState::Alive(_)) => Ok(false),
        Some(NodeState::Dead(_)) => Ok(true),
        _ => anyhow::bail!(
            "Cannot confirm failed peer monitor {}",
            suspect.id().value()
        ),
    }
}

impl Participant {
    pub(super) fn recover_before_join(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let r = self.roster()?;
            // Active survivors already own their readers and run the sweep.
            // Don't use up their reserved reader slots during simultaneous joins.
            if r.count > 0
                && self
                    .live()?
                    .is_some_and(|live| r.entries().iter().any(|m| live.contains_key(&m.instance)))
            {
                return Ok(());
            }
            match self.sweep()? {
                Sweep::Healthy => return Ok(()),
                Sweep::Retired => self.others.clear(),
                Sweep::Retry | Sweep::Interrupted(_) => {
                    ensure!(
                        Instant::now() < deadline,
                        "Previous workspace writer has not settled; retry after its children exit"
                    );
                    thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }

    fn final_state(&self, roster: &Roster, member: &Member) -> Result<super::PeerState> {
        let state = *self
            .others
            .get(&member.instance)
            .context("Missing final peer state")?
            .get();
        state.validate_final(roster, member)?;
        Ok(state)
    }

    fn safe_to_clean(&mut self, snapshot: &Roster, m: &Member) -> Result<bool> {
        if !self.others.contains_key(&m.instance) {
            self.readers(snapshot)?;
        }
        let state = self
            .final_state(snapshot, m)
            .context("Cannot verify dead peer's final state")?;
        if !state.busy() || self.health.verified.get(&m.instance) == Some(&state.command()) {
            return Ok(true);
        }
        if self.health.checking.is_some()
            || !writers::quiet(state.command(), Uuid::from_bytes(m.session))?
        {
            return Ok(false);
        }
        let home = self.home.clone();
        let root = self.root.clone();
        let sid = Uuid::from_bytes(m.session);
        // Recovery is rare. Keep private Git locking, subprocess waits and
        // potentially large scans off both the roster gate and the IPC owner.
        let check = verify(home, root, sid)?;
        self.health.checking = Some((m.instance, state.command(), check));
        Ok(false)
    }

    pub(super) fn sweep(&mut self) -> Result<Sweep> {
        self.health.uncertain = true;
        let snapshot = self.roster()?;
        if self
            .health
            .checking
            .as_ref()
            .is_some_and(|(_, _, check)| check.is_finished())
        {
            let (id, command, check) = self
                .health
                .checking
                .take()
                .context("Missing recovery check")?;
            check
                .join()
                .map_err(|_| anyhow::anyhow!("Workspace verification panicked"))??;
            self.health.verified.insert(id, command);
        }
        self.health
            .cleaned
            .retain(|id| snapshot.position(*id).is_ok());
        self.health
            .verified
            .retain(|id, _| snapshot.position(*id).is_ok());
        let mut live = HashSet::new();
        let mut unknown = false;
        let mut dead_nodes = Vec::new();
        Node::<Ipc>::list(self.node.config(), |node| {
            match node {
                NodeState::Alive(a) => {
                    live.insert(a.id().value().to_be_bytes());
                }
                NodeState::Dead(dead) => dead_nodes.push(dead),
                NodeState::Inaccessible(_) | NodeState::Undefined(_) => unknown = true,
            }
            CallbackProgression::Continue
        })?;
        if unknown || self.roster()?.revision != snapshot.revision {
            return Ok(Sweep::Retry);
        }
        let mut interrupted = None;
        for dead in dead_nodes {
            let id = dead.id().value().to_be_bytes();
            let member = snapshot.position(id).ok();
            if member.is_none()
                && !dead.details().as_ref().is_some_and(|d| {
                    let name = d.name().as_str();
                    name.starts_with(&self.scope) || name.starts_with("fh-")
                })
            {
                continue;
            }
            if !confirmed_dead(&self.node, &dead)? {
                return Ok(Sweep::Retry);
            }
            if let Some(i) = member
                && !self.safe_to_clean(&snapshot, &snapshot.members[i])?
            {
                interrupted = Some(id);
                continue;
            }
            match dead.try_remove_stale_resources() {
                Ok(()) => {
                    if member.is_some() {
                        self.health.cleaned.insert(id);
                    }
                }
                Err(iceoryx2::node::NodeCleanupFailure::AnotherInstanceIsCleaningUpTheNode) => {
                    unknown = true
                }
                Err(e) => return Err(e.into()),
            }
        }
        if self.health.cleaned.is_empty()
            && let Some(id) = interrupted
        {
            return Ok(Sweep::Interrupted(id));
        }
        if unknown {
            return Ok(Sweep::Retry);
        }
        self.finish_sweep(snapshot, &live)
    }

    fn finish_sweep(&mut self, snapshot: Roster, live: &HashSet<Id>) -> Result<Sweep> {
        if self.health.cleaned.is_empty() {
            if snapshot
                .entries()
                .iter()
                .any(|m| !live.contains(&m.instance))
                || self.roster()?.revision != snapshot.revision
            {
                return Ok(Sweep::Retry);
            }
            self.health.uncertain = false;
            return Ok(Sweep::Healthy);
        }
        let Some(mut gate) = self.try_gate()? else {
            return Ok(Sweep::Retry);
        };
        let r = &mut gate.roster;
        if r.revision != snapshot.revision {
            return Ok(Sweep::Retry);
        }
        if self.output.is_some() {
            r.position(self.me.instance)?;
        }
        // Match every proof to the exact instance and command before advancing
        // the epoch. Removal invalidates even requests that missed the crash.
        let mut retired = Vec::new();
        for (i, m) in r.entries().iter().enumerate() {
            if !self.health.cleaned.contains(&m.instance) {
                continue;
            }
            ensure!(!live.contains(&m.instance), "Contradictory node state");
            let state = self.final_state(r, m)?;
            if state.busy() && self.health.verified.get(&m.instance) != Some(&state.command()) {
                return Ok(Sweep::Interrupted(m.instance));
            }
            retired.push((i, state.command()));
        }
        for &(i, _) in retired.iter().rev() {
            r.remove(i)?;
        }
        // A crash may have left unreported writes, even at generation zero.
        r.last_recovery_epoch = r.epoch;
        gate.publish()?;
        for (_, command) in retired {
            writers::retire(command);
        }
        self.health.cleaned.clear();
        Ok(Sweep::Retired)
    }
}

fn verify(
    home: std::path::PathBuf,
    root: std::path::PathBuf,
    sid: Uuid,
) -> Result<thread::JoinHandle<Result<()>>> {
    Ok(thread::Builder::new()
        .name("freehands-reverify".into())
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(Snapshots::reverify(&home, &root, sid))
        })?)
}

// Windows loses a mapping when the last process handle closes. Only if
// there is NO surviving owner do we use the monitor identity and the
// session-named job before opening the roster. A live roster always owns
// its own recovery; never reset it on an open error.
#[cfg(windows)]
pub(super) fn recover_last_owner(
    node: &super::Node<Ipc>,
    scope: &str,
    home: &std::path::Path,
    root: &std::path::Path,
) -> Result<()> {
    let mut dead = Vec::new();
    let mut survivor = false;
    let prefix = format!("{scope}/");
    Node::<Ipc>::list(node.config(), |n| {
        match n {
            NodeState::Alive(a) if a.id() != node.id() => {
                survivor |= a
                    .details()
                    .as_ref()
                    .is_none_or(|d| d.name().as_str().starts_with(&prefix));
            }
            NodeState::Dead(d) => {
                if let Some(sid) = d
                    .details()
                    .as_ref()
                    .and_then(|info| info.name().as_str().strip_prefix(&prefix))
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    dead.push((d, sid));
                }
            }
            NodeState::Undefined(_) | NodeState::Inaccessible(_) => survivor = true,
            _ => (),
        }
        // A single possible survivor rules out last-owner cleanup.
        if survivor {
            CallbackProgression::Stop
        } else {
            CallbackProgression::Continue
        }
    })?;
    if !survivor {
        // One live instance rules out last-owner recovery for the entire set.
        for (d, _) in &dead {
            if !confirmed_dead(node, d)? {
                return Ok(());
            }
        }
        for (d, sid) in dead {
            ensure!(
                writers::session_quiet(sid)?,
                "Interrupted writer still active; retry after its children exit"
            );
            verify(home.to_owned(), root.to_owned(), sid)?
                .join()
                .map_err(|_| anyhow::anyhow!("Workspace verification panicked"))??;
            d.try_remove_stale_resources()?;
        }
    }
    Ok(())
}
