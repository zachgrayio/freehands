//! Observer-local public history. Never serialized into IPC, model input or session files.
use super::{Peer, PeerView};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::SystemTime,
};

const LIMIT: usize = 1000;
// The live roster has at most 16 participants. Also retain recent departures.
const SOURCES: usize = 32;

/// What the local participant observed, not an authorization to edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActivityKind {
    /// A published plan (empty when explicitly cleared).
    Outbox,
    /// A reservation appeared.
    Locked,
    /// A reservation ended or its owner departed.
    Released,
    /// A verified change was announced.
    Edited,
}

/// One public event, ordered by receipt even if the clock moves backwards.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Activity {
    /// Monotonic across participants in this observer.
    pub seq: u64,
    /// Stable Outbox number; lock and edit events do not consume numbers.
    pub message_index: Option<u64>,
    /// Local receipt time.
    pub at: SystemTime,
    /// Session UUID.
    pub id: String,
    /// Public event category.
    pub kind: ActivityKind,
    /// Markdown or newline-separated paths.
    pub text: String,
}

type Queue = Arc<VecDeque<Arc<Activity>>>;
/// Cheap-to-clone, bounded snapshot shared with the terminal and desktop.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct History {
    seq: u64,
    messages: u64,
    plans: HashMap<String, Queue>,
    changes: Queue,
}
impl History {
    /// All retained publications, ordered within each session.
    pub fn plans(&self) -> impl Iterator<Item = &Arc<Activity>> {
        self.plans.values().flat_map(|q| q.iter())
    }
    /// Lock and edit events, oldest first.
    pub fn changes(&self) -> impl DoubleEndedIterator<Item = &Arc<Activity>> {
        self.changes.iter()
    }
    /// Last receipt number for display invalidation.
    pub fn revision(&self) -> u64 {
        self.seq
    }

    fn push(&mut self, id: &str, kind: ActivityKind, text: String) {
        self.seq += 1;
        let q = if kind == ActivityKind::Outbox {
            self.messages += 1;
            self.plans.entry(id.to_owned()).or_default()
        } else {
            &mut self.changes
        };
        let q = Arc::make_mut(q);
        if q.len() == LIMIT {
            q.pop_front();
        }
        q.push_back(Arc::new(Activity {
            seq: self.seq,
            message_index: (kind == ActivityKind::Outbox).then_some(self.messages),
            at: SystemTime::now(),
            id: id.into(),
            kind,
            text,
        }));
    }
    fn plan(&mut self, id: &str, text: &str) {
        // Hello, status repair and phase changes can all repeat the same plan.
        let last = self
            .plans
            .get(id)
            .and_then(|q| q.back())
            .map_or("", |e| e.text.as_str());
        if last != text {
            self.push(id, ActivityKind::Outbox, text.into());
        }
    }
    pub(super) fn edited(&mut self, id: &str, files: &[String]) {
        if !files.is_empty() {
            self.push(id, ActivityKind::Edited, files.join("\n"));
        }
    }
    pub(super) fn locks(&mut self, old: Option<&Peer>, new: Option<&Peer>) {
        let Some(owner) = new.or(old) else { return };
        let before = old.map_or(&[][..], |p| p.paths.as_slice());
        let after = new.map_or(&[][..], |p| p.paths.as_slice());
        if before == after {
            return;
        }
        for (paths, other, kind) in [
            (before, after, ActivityKind::Released),
            (after, before, ActivityKind::Locked),
        ] {
            let delta = paths
                .iter()
                .filter(|s| !other.contains(s))
                .map(String::as_str)
                .collect::<Vec<_>>();
            if !delta.is_empty() {
                self.push(&owner.id, kind, delta.join("\n"));
            }
        }
    }
}

impl PeerView {
    pub(super) fn publish_plan(&mut self, id: &str, text: &str) -> bool {
        let before = self.history.revision();
        self.history.plan(id, text);
        let plans = &mut self.history.plans;
        // A quiet but connected participant must not lose its history when
        // many short-lived sessions pass through the workspace.
        if plans.len() > SOURCES
            && let Some(oldest) = plans
                .values()
                .filter_map(|q| q.back())
                .filter(|e| {
                    e.id != id && e.id != self.local.id && !self.peers.iter().any(|p| p.id == e.id)
                })
                .min_by_key(|e| e.seq)
                .cloned()
        {
            plans.remove(&oldest.id);
        }
        self.history.revision() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn churn_keeps_live_participants_and_does_not_serialize_history() {
        let mut v = PeerView::default();
        v.local.id = "me".into();
        v.peers.push(Peer {
            id: "quiet".into(),
            ..Default::default()
        });
        v.publish_plan("me", "prior plan");
        v.publish_plan("quiet", "prior plan");
        for i in 0..SOURCES * 2 {
            v.publish_plan(&i.to_string(), "prior plan");
        }
        assert_eq!(v.history.plans.len(), SOURCES);
        assert!(v.history.plans.contains_key("me") && v.history.plans.contains_key("quiet"));
        assert!(
            !serde_json::to_string(&v)
                .expect("serialize peer view")
                .contains("prior plan")
        );
    }
    #[test]
    fn only_messages_consume_outbox_numbers() {
        let mut h = History::default();
        h.plan("a", "hello");
        h.edited("a", &["file".into()]);
        h.plan("b", "world");
        assert_eq!(h.plans["b"][0].message_index, Some(2));
        assert_eq!(h.changes[0].message_index, None);
    }
    #[test]
    fn independent_windows_deduplicate_and_preserve_clears() {
        let mut h = History::default();
        h.plan("b", "keep");
        let snapshot = h.clone();
        for n in 0..1001 {
            h.plan("a", &n.to_string());
            h.plan("a", &n.to_string());
        }
        h.plan("a", "");
        assert_eq!(h.plans().count(), 1001);
        assert_eq!(h.revision(), 1003);
        assert_eq!(snapshot.plans().count(), 1);
        assert_eq!(
            h.plans["a"].front().expect("oldest retained plan").text,
            "2"
        );
        assert!(h.plans["a"].back().expect("clear event").text.is_empty());
        assert_eq!(h.plans["b"].back().expect("other peer's plan").text, "keep");
    }
}
