//! The GUI borrows the agent's live bus feed. A GUI listener never claims an editor slot.
use tokio::sync::watch;
use zgui::prelude::*;

use crate::Member;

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
                out.send(view).expect("publish roster");
            },
        ));
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            assert_eq!(
                updates.recv().await.expect("initial roster").members[0].id,
                "old"
            );
            first.send_modify(|peer| peer.paths.push("src/lib.rs".into()));
            assert_eq!(
                updates.recv().await.expect("updated paths").members[0].paths,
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
            let view = updates.recv().await.expect("switched roster");
            assert_eq!(view.folder, "two");
            assert_eq!(view.members[0].id, "new");
            assert_eq!(first.receiver_count(), 0);
            drop(next);
            let view = updates.recv().await.expect("disconnected roster");
            assert!(!view.connected && view.members.is_empty());
            drop(binding);
            task.await.expect("roster listener");
        })
        .await
        .expect("roster update timed out");
    }
}
