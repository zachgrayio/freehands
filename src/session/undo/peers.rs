//! Passive display of completed prompts, never a source of restore actions.
use super::{Diff, Entry, Snapshots, entries, now, restore::same_folder};
use crate::peer::PeerView;
use futures_util::{
    StreamExt,
    stream::{self, BoxStream},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

/// Per-view subscription. The TUI polls between turns to avoid interrupting
/// a streamed message. ACP notices are independent of the conversation.
#[derive(Default)]
pub struct PeerTurns {
    updates: Option<BoxStream<'static, (Entry, Diff)>>,
    // One command hash per peer-edited path. A later write to the same
    // path has a different after-commit and must still be shown.
    displayed: HashMap<String, String>,
}

impl PeerTurns {
    /// Start at attachment, not at the beginning of the other sessions' history.
    pub fn subscribe(repo: Snapshots, view: watch::Receiver<PeerView>) -> Self {
        let reader = Reader {
            repo,
            view,
            since: now(),
            seen: HashSet::new(),
            pending: Vec::new(),
            retry: 0,
        };
        let updates = stream::unfold(reader, |mut reader| async move {
            let update = reader.next().await?;
            Some((update, reader))
        })
        .boxed();
        Self {
            updates: Some(updates),
            ..Self::default()
        }
    }

    /// Suppress a command already attributed to a peer by a local turn.
    pub fn displayed(&mut self, diff: &Diff) {
        for (after, path) in &diff.peer_notices {
            self.displayed.insert(path.clone(), after.clone());
        }
    }

    /// Wait for one peer's net, verified edits. Dropping this future during
    /// input handling leaves the in-flight read and its cursor in the stream.
    pub async fn next(&mut self) -> (String, Arc<String>) {
        let (id, diff, indices) = self.visible().await;
        let patch = indices
            .into_iter()
            .map(|i| diff.patch(i))
            .collect::<String>();
        (format!("Peer {id} · Turn changes"), patch.into())
    }

    // The editor only needs paths, never prompt labels, patches or undo rights.
    pub(crate) async fn next_paths(&mut self) -> (String, Vec<String>) {
        let (id, diff, indices) = self.visible().await;
        (
            id,
            indices.into_iter().map(|i| diff.paths[i].clone()).collect(),
        )
    }

    async fn visible(&mut self) -> (String, Diff, Vec<usize>) {
        while let Some(updates) = &mut self.updates {
            let Some((entry, mut diff)) = updates.next().await else {
                self.updates = None;
                break;
            };
            let Some(ev) = entry.evidence else { continue };
            let mut indices = vec![];
            for (i, path) in diff.paths.iter().enumerate() {
                let Some(after) = ev.visible_edit(path) else {
                    continue;
                };
                if self.displayed.get(path).is_some_and(|seen| seen == after) {
                    self.displayed.remove(path);
                } else {
                    indices.push(i);
                }
            }
            for name in &entry.ignored {
                let i = diff.paths.len();
                diff.ignored_notice(name, None);
                if diff.paths.len() > i {
                    indices.push(i);
                }
            }
            if !indices.is_empty() {
                return (entry.owner[..8].to_owned(), diff, indices);
            }
        }
        std::future::pending().await
    }
}

struct Reader {
    repo: Snapshots,
    view: watch::Receiver<PeerView>,
    since: f64,
    seen: HashSet<(String, String)>,
    pending: Vec<Entry>,
    retry: u32,
}

impl Reader {
    async fn next(&mut self) -> Option<(Entry, Diff)> {
        loop {
            while let Some(entry) = self.pending.pop() {
                let Some(end) = &entry.end else { continue };
                let key = (entry.owner.clone(), entry.commit.clone());
                if !self.seen.contains(&key)
                    && let Ok(diff) = self.repo.diff(entry.baseline(), end, None, "").await
                {
                    self.seen.insert(key);
                    return Some((entry, diff));
                }
            }
            // Phase transitions precede Turn::finish. Retry only an idle
            // peer's unfinished publication, never poll an idle workspace.
            tokio::select! {
                changed = self.view.changed() => { changed.ok()?; self.retry = 0; },
                _ = tokio::time::sleep(Duration::from_millis(50 << self.retry.min(5))), if self.retry > 0 => {}
            }
            let ids = {
                let v = self.view.borrow_and_update();
                v.peers
                    .iter()
                    .filter(|p| p.phase == "idle")
                    .map(|p| &p.id)
                    .chain(v.departures.iter().map(|(_, id)| id))
                    .filter_map(|id| Uuid::parse_str(id).ok())
                    .collect::<HashSet<_>>()
            };
            if ids.is_empty() {
                self.retry = 0;
                continue;
            }
            let repo = self.repo.clone();
            let since = self.since;
            let (mut completed, unfinished) = tokio::task::spawn_blocking(move || {
                let mut completed = Vec::new();
                let mut unfinished = false;
                for id in ids {
                    let dir = repo.session.with_file_name(id.to_string());
                    if dir == repo.session || !same_folder(&dir, &repo.root) {
                        continue;
                    }
                    let Ok(list) = entries(&dir) else { continue };
                    unfinished |= list
                        .last()
                        .is_some_and(|e| e.end.is_none() && e.time > super::verified_until(&dir));
                    completed.extend(list.into_iter().filter(|e| {
                        Some(e.owner.as_ref()) == dir.file_name()
                            && e.end_time.is_some_and(|t| t > since)
                            && e.end.is_some()
                            && e.evidence
                                .as_ref()
                                .is_some_and(|ev| ev.has_edits() || !e.ignored.is_empty())
                    }));
                }
                (completed, unfinished)
            })
            .await
            .ok()?;
            self.retry = if unfinished && self.retry < 8 {
                self.retry + 1
            } else {
                0
            };
            completed.sort_by(|a, b| {
                b.end_time
                    .partial_cmp(&a.end_time)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            self.pending = completed;
        }
    }
}
