//! The GUI borrows the agent's live bus feed. A GUI listener never claims an editor slot.
use tokio::sync::watch;
use zgui::prelude::*;

#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub struct Member {
    pub id: String,
    pub local: bool,
    pub title: String,
    pub phase: String,
    pub task: String,
    pub paths: Vec<String>,
    pub last_message: Option<String>,
    pub generation: u64,
}

impl Member {
    pub fn details(&self) -> String {
        let mut lines = Vec::new();
        if !self.title.is_empty() {
            lines.push(self.title.clone());
        }
        if !self.task.is_empty() && self.phase != self.task {
            lines.push(self.task.clone());
        }
        if !self.paths.is_empty() {
            lines.push(format!("Editing {}", self.paths.join(", ")));
        }
        if let Some(note) = &self.last_message {
            lines.push(format!("› {note}"));
        }
        if self.generation > 0 {
            lines.push(format!("Revision {}", self.generation));
        }
        lines.join("\n")
    }
}

#[derive(Clone)]
pub(crate) struct Binding<T> {
    pub folder: String,
    pub feed: Option<watch::Receiver<T>>,
}

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    pub folder: String,
    pub connected: bool,
    pub members: Vec<Member>,
}

async fn listen<T: Clone>(
    mut bindings: watch::Receiver<Binding<T>>,
    project: fn(&T) -> Vec<Member>,
    mut publish: impl FnMut(Snapshot),
) {
    'rebind: loop {
        let Binding { folder, mut feed } = bindings.borrow_and_update().clone();
        loop {
            // Never hold a watch guard while invoking the UI or waiting on another channel.
            let members = feed
                .as_mut()
                .map(|rx| project(&rx.borrow_and_update()))
                .unwrap_or_default();
            publish(Snapshot {
                folder: folder.clone(),
                connected: feed.is_some(),
                members,
            });
            tokio::select! {
                biased;
                change = bindings.changed() => {
                    if change.is_err() { return; }
                    continue 'rebind;
                }
                change = async {
                    match &mut feed {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                } => if change.is_err() { feed = None; },
            }
        }
    }
}

pub(crate) fn subscribe<T: Clone + 'static>(
    bindings: watch::Receiver<Binding<T>>,
    project: fn(&T) -> Vec<Member>,
) -> RwSignal<Snapshot> {
    let current = RwSignal::new(Snapshot::default());
    let window = use_window();
    let _task = spawn_local(async move {
        listen(bindings, project, move |snapshot| current.set(snapshot)).await;
        // A normal /quit, trust prompt cancellation or worker error ends this window.
        window.close();
    });
    current
}

impl Snapshot {
    pub fn breadcrumb(&self) -> String {
        if self.folder.is_empty() {
            return "Freehands".into();
        }
        let folder = std::path::Path::new(&self.folder)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let title = self
            .members
            .iter()
            .find(|m| m.local)
            .map(|m| m.title.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Session");
        format!("{folder}   /   {title}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bus_listener_follows_the_active_workspace_and_clears_disconnected_state() {
        let (first, rx) = watch::channel(Member {
            id: "old".into(),
            ..Default::default()
        });
        let (binding, bindings) = watch::channel(Binding {
            folder: "one".into(),
            feed: Some(rx),
        });
        let (out, mut updates) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(listen(
            bindings,
            |peer| vec![peer.clone()],
            move |view| {
                out.send(view).unwrap();
            },
        ));
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            assert_eq!(updates.recv().await.unwrap().members[0].id, "old");
            first.send_modify(|peer| peer.paths.push("src/lib.rs".into()));
            assert_eq!(
                updates.recv().await.unwrap().members[0].paths,
                ["src/lib.rs"]
            );
            let (next, rx) = watch::channel(Member {
                id: "new".into(),
                ..Default::default()
            });
            binding.send_replace(Binding {
                folder: "two".into(),
                feed: Some(rx),
            });
            let view = updates.recv().await.unwrap();
            assert_eq!(view.folder, "two");
            assert_eq!(view.members[0].id, "new");
            assert_eq!(first.receiver_count(), 0);
            drop(next);
            let view = updates.recv().await.unwrap();
            assert!(!view.connected && view.members.is_empty());
            drop(binding);
            task.await.unwrap();
        })
        .await
        .unwrap();
    }
}
