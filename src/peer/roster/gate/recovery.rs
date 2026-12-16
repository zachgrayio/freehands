//! A missing node or a timeout is not evidence of death. Only successful
//! cleanup of a confirmed dead instance permits its retirement. Keep proof
//! across short gate contention, and never transfer it across session resumes.
use super::{Id, Ipc, Participant, Roster};
use anyhow::{Context, Result, ensure};
use iceoryx2::{node::NodeView, prelude::*};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Health {
    uncertain: bool,
    cleaned: HashSet<Id>,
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

impl Participant {
    /// Called on lifecycle events and periodically while peered. Never hold
    /// the writer during OS enumeration or cleanup. A gate holder may have
    /// died while registering, before it appeared in the membership vector.
    pub(super) fn sweep(&mut self) -> Result<Sweep> {
        self.health.uncertain = true;
        let snapshot = self.roster()?;
        self.health
            .cleaned
            .retain(|id| snapshot.position(*id).is_ok());
        let mut live = HashSet::new();
        let mut unknown = false;
        let mut failure = None;
        Node::<Ipc>::list(self.node.config(), |node| {
            let id = node.node_id().value().to_be_bytes();
            match node {
                NodeState::Alive(_) => {
                    live.insert(id);
                }
                NodeState::Dead(dead) => {
                    let member = snapshot.position(id).is_ok();
                    if member
                        || dead
                            .details()
                            .as_ref()
                            .is_some_and(|d| d.name().as_str().starts_with(&self.scope))
                    {
                        match dead.try_remove_stale_resources() {
                            Ok(()) => {
                                if member {
                                    self.health.cleaned.insert(id);
                                }
                            }
                            Err(iceoryx2::node::NodeCleanupFailure::AnotherInstanceIsCleaningUpTheNode) => unknown = true,
                            Err(e) => failure = Some(e),
                        }
                    }
                }
                NodeState::Inaccessible(_) | NodeState::Undefined(_) => unknown = true,
            }
            CallbackProgression::Continue
        })?;
        if let Some(e) = failure {
            return Err(e.into());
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
        r.position(self.me.instance)?;
        // Check all entries against the old epoch before advancing it. Peers
        // without a readable final value are not safe to classify as idle.
        let mut retired = Vec::new();
        for (i, m) in r.entries().iter().enumerate() {
            if !self.health.cleaned.contains(&m.instance) {
                continue;
            }
            ensure!(!live.contains(&m.instance), "Contradictory node state");
            let state = self
                .peer(r, m)
                .context("Cannot verify dead peer's final state")?;
            if state.busy() {
                // A live descendant of the dead process may still be writing.
                // Keep both the claim and the membership; no time-based unlock.
                return Ok(Sweep::Interrupted(m.instance));
            }
            retired.push(i);
        }
        for i in retired.into_iter().rev() {
            r.remove(i)?;
        }
        gate.publish()?;
        self.health.cleaned.clear();
        // Require a fresh registry pass and epoch acknowledgement before use.
        Ok(Sweep::Retired)
    }
}
