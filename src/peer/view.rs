//! Only bounded public data crosses to the UI. Private RPC excerpts never enter here.
use serde::Serialize;

/// Immutable workspace view, ordered by session ID.
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize)]
#[allow(clippy::exhaustive_structs)] // Public DTOs are also constructed by external UI clients.
pub struct PeerView {
    /// Observer-local public events, never sent to other participants.
    #[serde(skip)]
    pub history: super::History,
    /// This instance's most recently published Markdown.
    pub own: String,
    /// This session's public state for the self drawer. Never included in
    /// the peer count, remote change digest or serialized workspace list.
    #[serde(skip)]
    pub local: Peer,
    /// Live sessions, excluding self.
    pub peers: Vec<Peer>,
    /// Bounded (instance, session) tombstones for editors that left between requests.
    #[serde(skip)]
    pub departures: Vec<(String, String)>,
}
/// Public state of a live participant.
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[allow(clippy::exhaustive_structs)] // Public DTOs are also constructed by external UI clients.
pub struct Peer {
    /// Session UUID.
    pub id: String,
    /// Distinguishes successive processes resuming a session.
    pub instance: String,
    /// Display name.
    pub title: String,
    /// Current activity.
    pub phase: String,
    /// Bounded objective.
    pub task: String,
    /// Public note, not private transcript data.
    pub markdown: String,
    /// Current claims.
    pub paths: Vec<String>,
    /// Last verified changes.
    pub edited: Vec<String>,
    /// Most recent messages to us.
    pub notes: Vec<String>,
    /// Last observed change generation.
    pub generation: u64,
}

impl PeerView {
    // The view is only for diagnostics. The gate, not this cache, decides
    // whether to admit the caller, including when a peer has just left.
    pub(super) fn waiting(&self, requested: &super::Paths) -> String {
        for peer in &self.peers {
            for path in &peer.paths {
                let key = path.replace('/', "\0");
                if requested.overlaps(std::iter::once(key.as_bytes())) {
                    let phase = if peer.phase.is_empty() {
                        "editing"
                    } else {
                        &peer.phase
                    };
                    return format!("Waiting for peer {}: {path} — {phase}", &peer.id[..8]);
                }
            }
        }
        "Waiting for workspace admission".into()
    }
}
