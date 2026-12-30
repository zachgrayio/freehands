use super::*;
use tokio::time::timeout;

#[tokio::test]
async fn immediate_rejoin_with_an_independent_reader() -> Result<()> {
    let home = tempfile::tempdir()?;
    let root = home.path();
    let mut a = client::PeerHandle::connect(root, root, Uuid::new_v4()).await?;
    let sid = Uuid::new_v4();
    for _ in 0..3 {
        let mut b = client::PeerHandle::connect(root, root, sid).await?;
        b.observe().await?;
        a.observe().await?;
        b.leave().await?;
    }
    a.leave().await
}

#[tokio::test]
async fn overlapping_writers_wait_and_recheck_the_original_observation() -> Result<()> {
    use tokio_util::sync::CancellationToken;
    let home = tempfile::tempdir()?;
    let root = home.path();
    let worker = Worker::start(root).await?;
    let mut a = worker.join(root, Uuid::new_v4()).await?;
    let mut b = worker.join(root, Uuid::new_v4()).await?;
    let seen = a.observe().await?;
    let old = b.observe().await?;
    let cancel = CancellationToken::new();
    let wait = Duration::from_secs(3);
    let writer = a
        .reserve(&seen, Paths::workspace(), wait, &cancel, || {})
        .await?;
    let (waiting, queued) = oneshot::channel();
    let claim = b.reserve(&old, Paths::workspace(), wait, &cancel, || {
        let _ = waiting.send(());
    });
    let release = async {
        queued.await?;
        writer.complete(Some(Paths::workspace())).await
    };
    let (write, released) = tokio::join!(claim, release);
    released?;
    assert!(
        write
            .err()
            .is_some_and(|e| e.to_string().contains("invalidated"))
    );
    a.leave().await?;
    b.leave().await?;
    worker.shutdown().await
}

#[tokio::test]
async fn abandoned_grant_invalidates_then_releases() -> Result<()> {
    let home = tempfile::tempdir()?;
    let root = home.path();
    let worker = Worker::start(root).await?;
    let mut a = worker.join(root, Uuid::new_v4()).await?;
    let mut b = worker.join(root, Uuid::new_v4()).await?;
    let seen = a.observe().await?;
    let old = b.observe().await?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let wait = Duration::from_secs(4);
    let grant = a
        .reserve(&seen, Paths::workspace(), wait, &cancel, || {})
        .await?;
    drop(grant);
    let stale = b
        .reserve(&old, Paths::workspace(), wait, &cancel, || {})
        .await;
    assert!(
        stale
            .err()
            .is_some_and(|e| e.to_string().contains("invalidated"))
    );
    let fresh = b.observe().await?;
    b.reserve(&fresh, Paths::workspace(), wait, &cancel, || {})
        .await?
        .complete(None)
        .await?;
    a.leave().await?;
    b.leave().await?;
    worker.shutdown().await
}

#[tokio::test]
async fn no_samples_shutdown() -> Result<()> {
    let home = tempfile::tempdir()?;
    let worker = Worker::start(home.path()).await?;
    tokio::time::sleep(Duration::from_millis(25)).await;
    timeout(Duration::from_secs(3), worker.shutdown()).await??;
    Ok(())
}

#[tokio::test]
async fn registered_sessions_and_release_wake() -> Result<()> {
    let home = tempfile::tempdir()?;
    let root = home.path();
    let worker = Worker::start(root).await?;
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let join = async |id| {
        worker
            .request(|r| Command::Join(root.to_owned(), id, r))
            .await
    };
    let mut updates = timeout(Duration::from_secs(6), join(a))
        .await
        .context("first join")??;
    let mut waiter = timeout(Duration::from_secs(6), join(b))
        .await
        .context("second join")??;
    let mut view = worker.request(|r| Command::View(b, r)).await?;
    let seen = timeout(Duration::from_secs(6), async {
        loop {
            if let Some(seen) = worker.request(|r| Command::Observe(a, r)).await? {
                return Ok::<_, anyhow::Error>(seen);
            }
            updates.changed().await?;
        }
    })
    .await
    .context("membership acknowledgement")??;
    let other = worker
        .request(|r| Command::Observe(b, r))
        .await?
        .context("missing observation")?;
    assert_eq!(
        worker
            .request(|r| Command::Admit(a, seen, 1, Paths::workspace(), r))
            .await?,
        Decision::Clear
    );
    assert_eq!(
        worker
            .request(|r| Command::Admit(b, other, 2, Paths::workspace(), r))
            .await?,
        Decision::Wait
    );
    // Arm the waiting peer, not the owner. Do not mistake the claim hint or
    // a two-second liveness sweep for notification of a verified release.
    assert!(view.borrow().peers.iter().any(|p| p.paths == ["."]));
    waiter.borrow_and_update();
    assert!(
        worker
            .request(|r| Command::Complete(a, 1, Some(Paths::workspace()), r))
            .await?
    );
    timeout(SWEEP / 2, async {
        waiter.changed().await?;
        view.wait_for(|v| {
            v.peers
                .iter()
                .any(|p| p.generation == 1 && p.paths.is_empty())
        })
        .await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("release wake and generation")??;
    use crate::peer::ActivityKind::{Locked, Released};
    let events: Vec<_> = view.borrow().history.changes().map(|e| e.kind).collect();
    assert_eq!(events, [Locked, Released]);
    assert!(worker.request(|r| Command::Leave(b, r)).await?);
    assert!(worker.request(|r| Command::Leave(a, r)).await?);
    worker.shutdown().await
}

#[tokio::test]
async fn waiting_for_a_verified_bash_edit() -> Result<()> {
    use crate::{
        session::{Mode, Session, undo::Snapshots},
        shell::{Args, Local, Runner},
    };
    use tokio_util::sync::CancellationToken;
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let cwd = root.path();
    let session = Session::open(
        home.path(),
        cwd,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    let turn = Snapshots::new(&session)?.checkpoint("peer test").await?;
    let worker = Worker::start(home.path()).await?;
    let mut a = worker.join(cwd, Uuid::new_v4()).await?;
    let mut b = worker.join(cwd, Uuid::new_v4()).await?;
    let observed = a.observe().await?;
    let old = b.observe().await?;
    let view = a.view().await?;
    let path = Paths::normalize(cwd, cfg!(windows), &["a.txt"])?;
    let token = CancellationToken::new();
    let wait = Duration::from_secs(5);
    let claim = a
        .reserve(&observed, path.clone(), wait, &token, || {})
        .await?;
    assert_eq!(view.borrow().local.paths, ["a.txt"]);
    let before = turn.boundary().await?;
    let args: Args =
        serde_json::from_str(r#"{"command":"printf 'observed\n' > a.txt", "editing":["a.txt"]}"#)?;
    let (_, code) = Local::new(1)
        .execute(
            &args,
            cwd,
            &session.dir,
            &session.dir.join("run.txt"),
            &token,
        )
        .await?;
    assert_eq!(code, 0);

    // The child exited but no verified Git boundary was published yet. Neither
    // a cancelled waiter nor a zero timeout can release the editing peer.
    let cancel = CancellationToken::new();
    let interrupted = b
        .reserve(&old, path.clone(), wait, &cancel, || cancel.cancel())
        .await;
    assert!(interrupted.is_err_and(|e| e.to_string() == "Interrupted"));
    let blocked = b
        .reserve(&old, path.clone(), Duration::ZERO, &token, || {})
        .await;
    assert!(blocked.is_err_and(|e| e.to_string().contains("timed out")));
    let (ready, waiting) = oneshot::channel();
    let (denied, finished) = tokio::join!(
        b.reserve(&old, path.clone(), wait, &token, || {
            let _ = ready.send(());
        }),
        async {
            waiting.await?;
            let diff = turn.command(&before, false).await?;
            ensure!(diff.text.contains("observed"));
            claim.complete(Some(path.clone())).await
        }
    );
    finished?;
    assert!(
        view.borrow().local.paths.is_empty(),
        "released local claim still visible"
    );
    assert!(denied.is_err_and(|e| e.to_string().contains("invalidated")));
    let fresh = b.observe().await?;
    b.reserve(&fresh, path, wait, &token, || {})
        .await?
        .complete(None)
        .await?;
    b.leave().await?;
    a.leave().await?;
    worker.shutdown().await
}

#[tokio::test]
async fn one_control_event_drains_more_than_one_batch() -> Result<()> {
    let home = tempfile::tempdir()?;
    let worker = Worker::start(home.path()).await?;
    let sid = Uuid::new_v4();
    let peer = worker.join(home.path(), sid).await?;
    let mut replies = Vec::new();
    for _ in 0..CAPACITY {
        let (tx, rx) = oneshot::channel();
        worker
            .queue
            .as_ref()
            .context("Worker stopped")?
            .try_send(Command::Observe(sid, tx))
            .map_err(|e| anyhow::anyhow!("IPC queue: {e}"))?;
        replies.push(rx);
    }
    worker.notifier.notify()?;
    timeout(Duration::from_secs(3), async {
        for rx in replies {
            ensure!(rx.await??.is_some());
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    // Shutdown has its own deadline and is not part of queue dispatch.
    peer.leave().await?;
    worker.shutdown().await
}

#[tokio::test]
async fn long_home_keeps_the_same_workspace_and_wake_channel() -> Result<()> {
    let temp = tempfile::tempdir()?;
    // Exercise the 255-byte connection-name limit even with a short TMPDIR.
    let depth = if cfg!(unix) { 4 } else { 2 };
    let home = temp
        .path()
        .join("nested-project-configuration-".repeat(depth));
    std::fs::create_dir_all(&home)?;
    let worker = Worker::start(&home).await?;
    let mut a = worker.join(temp.path(), Uuid::new_v4()).await?;
    let b = worker.join(temp.path(), Uuid::new_v4()).await?;
    assert!(!a.observe().await?.alone());
    b.leave().await?;
    a.leave().await?;
    worker.shutdown().await
}

#[tokio::test]
async fn overflow_repairs_only_public_state_without_blocking_local_server() -> Result<()> {
    let home = tempfile::tempdir()?;
    let root = home.path();
    let worker = Worker::start(root).await?;
    let a = worker.join(root, Uuid::new_v4()).await?;
    let mut b = worker.join(root, Uuid::new_v4()).await?;
    let c = worker.join(root, Uuid::new_v4()).await?;
    let mut view = b.view().await?;
    let mut other = c.view().await?;
    b.observe().await?;
    let wait = Duration::from_secs(5);
    // Roster membership can be ready before the bus introductions. Establish
    // a baseline on both subscribers before deliberately overflowing them.
    a.update(Update::Activity("ready".into())).await?;
    for v in [&mut view, &mut other] {
        timeout(
            wait,
            v.wait_for(|v| v.peers.len() == 2 && v.peers.iter().any(|p| p.phase == "ready")),
        )
        .await
        .context("peer introductions before overflow")??;
    }
    a.update(Update::Burst("keep codec_core".into())).await?;
    for v in [&mut view, &mut other] {
        timeout(
            wait,
            v.wait_for(|v| {
                v.peers
                    .iter()
                    .any(|p| p.phase == "burst-47" && p.markdown == "keep codec_core")
            }),
        )
        .await
        .context("public snapshot repair after overflow")??;
        assert!(!format!("{:?}", v.borrow()).contains("private"));
    }
    let b_id = other
        .borrow()
        .peers
        .iter()
        .find(|p| p.phase != "burst-47")
        .context("missing B")?
        .instance
        .clone();
    a.update(Update::Say(
        Some(*Uuid::parse_str(&b_id)?.as_bytes()),
        "only B".into(),
    ))
    .await?;
    a.update(Update::Say(None, "everyone".into())).await?;
    for (v, expected) in [
        (&mut view, vec!["only B", "everyone"]),
        (&mut other, vec!["everyone"]),
    ] {
        let seen = timeout(
            wait,
            v.wait_for(|v| {
                v.peers
                    .iter()
                    .any(|p| p.notes.last().is_some_and(|n| n == "everyone"))
            }),
        )
        .await
        .context("delivery after snapshot repair")??;
        let sender = seen
            .peers
            .iter()
            .find(|p| !p.notes.is_empty())
            .context("missing A")?;
        assert_eq!(sender.notes, expected);
        assert_eq!(sender.markdown, "keep codec_core");
        assert_eq!(seen.history.plans().count(), 1);
        assert_eq!(
            seen.history.plans().next().context("missing plan")?.text,
            "keep codec_core"
        );
    }
    c.leave().await?;
    b.leave().await?;
    a.leave().await?;
    worker.shutdown().await
}

#[tokio::test]
async fn detach_with_a_full_private_queue_retires_only_the_dropped_session() -> Result<()> {
    let home = tempfile::tempdir()?;
    let worker = Worker::start(home.path()).await?;
    let mut a = worker.join(home.path(), Uuid::new_v4()).await?;
    let b = worker.join(home.path(), Uuid::new_v4()).await?;
    let mut view = a.view().await?;
    let deadline = Duration::from_secs(5);
    timeout(deadline, view.wait_for(|v| v.peers.len() == 1)).await??;
    // Hold permits rather than racing the consumer. No Retire message can fit.
    let queue = worker.queue.as_ref().context("worker stopped")?;
    let permits = timeout(deadline, queue.reserve_many(CAPACITY)).await??;
    drop(b);
    timeout(deadline, view.wait_for(|v| v.peers.is_empty())).await??;
    drop(permits);
    assert!(a.observe().await?.alone());
    a.leave().await?;
    worker.shutdown().await
}

#[tokio::test]
async fn missed_control_wakes_do_not_strand_commands_or_shutdown() -> Result<()> {
    let home = tempfile::tempdir()?;
    let worker = Worker::start(home.path()).await?;
    let sid = Uuid::new_v4();
    // Registration can wait on filesystem and IPC setup under load. Time
    // the missed wake itself, not the cost of creating the workspace.
    let _watch = worker
        .request(|r| Command::Join(home.path().to_owned(), sid, r))
        .await?;
    tokio::time::sleep(CONTROL_RETRY).await;
    // Deliberately queue an observation without signaling the sleeping worker.
    let (tx, rx) = oneshot::channel();
    worker
        .queue
        .as_ref()
        .context("worker stopped")?
        .try_send(Command::Observe(sid, tx))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    assert!(
        timeout(Duration::from_secs(4), worker.wait_reply(rx))
            .await??
            .is_some()
    );
    tokio::time::sleep(CONTROL_RETRY).await;
    let mut driver = Arc::into_inner(worker.0).context("unexpected handle")?;
    // Disconnect without sending the initial shutdown hint either.
    driver.queue.take();
    timeout(
        Duration::from_secs(4),
        tokio::task::spawn_blocking(move || driver.stop()),
    )
    .await???;
    Ok(())
}

#[tokio::test]
async fn history_does_not_replay_earlier_join_replies_or_handoffs() -> Result<()> {
    let home = tempfile::tempdir()?;
    let root = home.path();
    let worker = Worker::start(root).await?;
    let a = worker.join(root, Uuid::new_v4()).await?;
    let id = Uuid::new_v4();
    let mut first = worker.join(root, id).await?;
    first.observe().await?;
    a.update(Update::Say(None, "obsolete".into())).await?;
    let mut old = first.view().await?;
    timeout(
        Duration::from_secs(4),
        old.wait_for(|v| v.peers.iter().any(|p| p.notes == ["obsolete"])),
    )
    .await??;
    first.leave().await?;
    let mut restarted = worker.join(root, id).await?;
    restarted.observe().await?;
    let mut view = restarted.view().await?;
    a.update(Update::Say(None, "current".into())).await?;
    timeout(
        Duration::from_secs(4),
        view.wait_for(|v| {
            v.peers
                .iter()
                .any(|p| p.notes.iter().any(|s| s == "current"))
        }),
    )
    .await??;
    assert_eq!(view.borrow().peers[0].notes, ["current"]);
    restarted.leave().await?;
    a.leave().await?;
    worker.shutdown().await
}

mod crash;

#[tokio::test]
async fn same_batch_leave_and_rejoin_releases_cached_readers() -> Result<()> {
    // Direct dispatch bypasses Owner::run. Keep socket binds from changing
    // permissions on files and directories created by parallel tests.
    #[cfg(target_os = "linux")]
    Owner::isolate_umask()?;
    let home = tempfile::tempdir()?;
    let root = home.path();
    let mut owner = Owner {
        abandoned: std::sync::mpsc::channel().1,
        home: root.to_owned(),
        sessions: HashMap::new(),
        next_sweep: None,
    };
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let _a = owner.join(root.to_owned(), a)?;
    let _b = owner.join(root.to_owned(), b)?;
    owner.refresh()?;
    let instance = owner.session(b)?.peer.me.instance;
    assert!(owner.session(a)?.peer.others.contains_key(&instance));
    let (tx, rx) = oneshot::channel();
    owner.dispatch(Command::Leave(b, tx));
    assert!(rx.await??);
    // The owner can process up to 16 commands between refreshes.
    let _next = owner.join(root.to_owned(), b)?;
    assert_ne!(owner.session(b)?.peer.me.instance, instance);
    // The existing peer can acknowledge the rejoin before the new peer's
    // first refresh. Observe may be queued in the same batch as Join.
    assert!(owner.session(a)?.peer.reconcile()?);
    let (tx, rx) = oneshot::channel();
    owner.dispatch(Command::Observe(b, tx));
    assert!(rx.await??.is_some());
    assert!(owner.session(b)?.peer.leave()?);
    assert!(owner.session(a)?.peer.leave()?);
    Ok(())
}
