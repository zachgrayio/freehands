//! Live, negotiated information only. Never put another session's work in
//! the local journal, assistant messages or an editor-owned tool call.
use super::{Lane, updates::Updates};
use crate::session::undo::PeerTurns;
use std::collections::HashMap;
use tokio_util::task::AbortOnDropHandle;

#[derive(Default)]
pub(super) struct Subscriptions(HashMap<String, AbortOnDropHandle<()>>);

impl Subscriptions {
    // The dispatcher attaches after replying to open. Moving a lane into a
    // prompt, loading history or repeating resume must not reset the cursor.
    pub fn attach(&mut self, agent: &Lane) {
        let sid = &agent.session.meta.id;
        if self.0.contains_key(sid) {
            return;
        }
        let Some(mut view) = agent.peer_view() else {
            return;
        };
        let mut previous = view.borrow_and_update().clone();
        let mut turns = agent
            .runner()
            .updates
            .snapshots
            .clone()
            .map(|repo| PeerTurns::subscribe(repo, view.clone()))
            .unwrap_or_default();
        let updates = agent.runner().updates.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = view.changed() => {
                        if changed.is_err() {break;}
                        let next = view.borrow_and_update().clone();
                        for peer in &next.peers {
                            let old = previous.peers.iter().find(|p|p.instance == peer.instance);
                            if old.map_or("", |p|p.markdown.as_str()) != peer.markdown {
                                let id = &peer.id[..8];
                                let note = peer.markdown.trim();
                                updates.notice(format!("Peer {id} updated shared.md"),
                                    if note.is_empty() {"Shared note cleared".into()} else {note.into()});
                            }
                        }
                        previous = next;
                    }
                    (id,paths) = turns.next_paths() => {
                        files(&updates, &format!("Peer {id} edited"), &paths);
                    }
                }
            }
        });
        self.0.insert(sid.clone(), AbortOnDropHandle::new(task));
    }

    pub fn detach(&mut self, sid: &str) {
        self.0.remove(sid);
    }
}

pub(super) fn external(updates: &Updates, paths: &[String]) {
    files(updates, "External changes to", paths);
}

fn files(updates: &Updates, source: &str, paths: &[String]) {
    const LIMIT: usize = 12;
    let count = paths.len();
    let noun = if count == 1 { "file" } else { "files" };
    let mut details = paths
        .iter()
        .take(LIMIT)
        .map(|path| path.escape_debug().take(200).collect::<String>())
        .collect::<Vec<_>>();
    if count > LIMIT {
        details.push(format!("… and {} more", count - LIMIT));
    }
    updates.notice(format!("{source} {count} {noun}"), details.join("\n"));
}
