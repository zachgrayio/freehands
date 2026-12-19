use super::*;
use MouseEventKind::*;
use freehands::peer::{Peer, PeerView};

fn participant(id: &str) -> Peer {
    Peer {
        id: id.into(),
        instance: id.into(),
        phase: "editing".into(),
        paths: (0..30).map(|i| format!("src/{i:02}.rs")).collect(),
        markdown: (0..36).map(|i| format!("Peer line {i}\n\n")).collect(),
        ..Peer::default()
    }
}
#[tokio::test]
async fn live_drawer_stable_selection_scroll_and_resize() {
    let mut ui = sample();
    let (tx, rx) = tokio::sync::watch::channel(PeerView {
        local: Peer {
            markdown: (0..36).map(|i| format!("Self line {i}\n\n")).collect(),
            ..participant("self1234")
        },
        peers: vec![participant("b123"), participant("c123")],
        ..PeerView::default()
    });
    ui.drawer.attach(Some(rx));
    key(&mut ui, KeyCode::F(1));
    let solo = snapshot(&mut ui, 120, 44);
    assert!(solo.contains("Self self1234") && !solo.contains("Peer b123"));
    key(&mut ui, KeyCode::F(3));
    let both = snapshot(&mut ui, 120, 44);
    assert!(both.contains("Peer b123 (1/2)") && both.contains(" more") && both.contains("F3 next"));
    let pos = |s: &str, name: &str| {
        s.lines()
            .position(|l| l.contains(name))
            .expect("drawer item") as u16
    };
    let grip = pos(&both, "↕ drag");
    mouse(&mut ui, ScrollDown, 10, grip - 1);
    let scrolled = snapshot(&mut ui, 120, 44);
    assert!(!scrolled.contains("Self line 0") && scrolled.contains("Peer line 0"));
    mouse(&mut ui, ScrollDown, 88, grip - 1);
    assert!(!snapshot(&mut ui, 120, 44).contains("Peer line 0"));
    key(&mut ui, KeyCode::F(3));
    tx.send_modify(|v| v.peers.insert(0, participant("a123")));
    ui.drawer.changed().await;
    assert!(snapshot(&mut ui, 120, 44).contains("Peer c123 (3/3)"));
    key(&mut ui, KeyCode::F(3));
    assert!(snapshot(&mut ui, 120, 44).contains("Peer a123 (1/3)"));
    mouse(&mut ui, Down(Left), 8, grip);
    mouse(&mut ui, Drag(Left), 8, 90);
    let high = pos(&snapshot(&mut ui, 120, 44), "↕ drag");
    assert!(high > grip && high < 32);
    mouse(&mut ui, Drag(Left), 8, 0);
    mouse(&mut ui, Up(Left), 8, 0);
    assert!(pos(&snapshot(&mut ui, 120, 44), "↕ drag") < grip);
    key(&mut ui, KeyCode::F(1));
    assert!(!snapshot(&mut ui, 100, 32).contains("Self self1234"));
    for (w, h) in [(16, 24), (8, 37), (88, 12)] {
        snapshot(&mut ui, w, h);
    }
    key(&mut ui, KeyCode::F(2));
    assert!(!snapshot(&mut ui, 100, 32).contains("↕ drag"));
}

#[tokio::test]
async fn peer_drawer_distinguishes_task_from_published_note() {
    let mut ui = sample();
    let (tx, rx) = tokio::sync::watch::channel(PeerView {
        peers: vec![Peer {
            id: "abcd1234".into(),
            instance: "first".into(),
            task: "Migrate consumers".into(),
            ..Peer::default()
        }],
        ..PeerView::default()
    });
    ui.drawer.attach(Some(rx));
    key(&mut ui, KeyCode::F(2));
    let task = snapshot(&mut ui, 100, 36);
    assert!(task.contains("Task: Migrate consumers") && !task.contains("Outbox empty"));

    tx.send_modify(|v| v.peers[0].markdown = "Keep binary compatibility".into());
    ui.drawer.changed().await;
    let note = snapshot(&mut ui, 100, 36);
    assert!(note.contains("Keep binary compatibility") && !note.contains("Migrate consumers"));
    assert!(!note.contains("Outbox empty"));

    tx.send_modify(|v| v.peers[0].markdown.clear());
    ui.drawer.changed().await;
    let cleared = snapshot(&mut ui, 100, 36);
    assert!(
        cleared.contains("Task: Migrate consumers")
            && !cleared.contains("Keep binary compatibility")
    );

    tx.send_modify(|v| v.peers[0].task.clear());
    ui.drawer.changed().await;
    let empty = snapshot(&mut ui, 100, 36);
    assert!(empty.contains("Outbox empty") && !empty.contains("Migrate consumers"));
}

#[tokio::test]
async fn self_drawer_tracks_claims_and_switches_back_to_solo_notes() {
    let mut ui = sample();
    let (tx, rx) = tokio::sync::watch::channel(PeerView {
        local: Peer {
            id: "abcd1234-5678".into(),
            phase: "editing".into(),
            task: "Check imports".into(),
            ..Peer::default()
        },
        peers: vec![participant("other")],
        ..PeerView::default()
    });
    ui.drawer.attach(Some(rx));
    key(&mut ui, KeyCode::F(1));
    let idle = snapshot(&mut ui, 110, 44);
    assert!(idle.contains("Self abcd1234 · editing") && idle.contains("No locked files"));
    assert!(idle.contains("Task: Check imports"));
    tx.send_modify(|v| v.local.paths.push("local.rs".into()));
    ui.drawer.changed().await;
    key(&mut ui, KeyCode::F(2));
    let both = snapshot(&mut ui, 110, 44);
    assert!(
        both.lines()
            .any(|row| row.contains("local.rs") && row.contains("src/00.rs"))
    );
    tx.send_modify(|v| {
        v.local.paths.clear();
        v.local.phase = "idle".into();
    });
    ui.drawer.changed().await;
    let released = snapshot(&mut ui, 110, 44);
    assert!(released.contains("Self abcd1234 · idle") && !released.contains("local.rs"));
    tx.send_modify(|v| v.peers.clear());
    ui.drawer.changed().await;
    let solo = snapshot(&mut ui, 110, 44);
    assert!(solo.contains("Outbox · outbox.md") && solo.contains("No live peers"));
}
