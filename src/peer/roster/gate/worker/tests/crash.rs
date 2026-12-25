use super::super::{client::PeerHandle, *};
use crate::shell::{Args, Local, Runner, writers};
use std::{fs, process::Command as Process};
use tokio_util::sync::CancellationToken;
const CHILD: &str = "FH_TEST_INTERRUPTED_WRITER";
const WAIT: Duration = Duration::from_secs(12);

// Exercise the production owner, client and Bash runner in a separate process.
#[tokio::test]
async fn writer_process() -> Result<()> {
    let Some(path) = std::env::var_os(CHILD) else {
        return Ok(());
    };
    let dir = PathBuf::from(path);
    let root = dir.join("work");
    let sid = Uuid::parse_str(&fs::read_to_string(dir.join("sid"))?)?;
    let mut h = PeerHandle::connect(&dir, &root, sid).await?;
    let seen = h.observe().await?;
    let cancel = CancellationToken::new();
    let g = h
        .reserve(&seen, Paths::workspace(), WAIT, &cancel, || {})
        .await?;
    fs::write(
        dir.join("token"),
        g.writers.as_ref().context("tracking")?.id.to_string(),
    )?;
    // The provider supervisor now terminates Bash when its owner dies. Also
    // exercise the gate with a tracked writer outside that lease, so a real
    // orphan must still drain before the workspace can be verified.
    #[cfg(unix)]
    let _orphan = g.track(async {
        let mut cmd = crate::shell::command("/bin/bash");
        cmd.command_mut().current_dir(&root).args([
            "-c",
            "for i in {1..400}; do if test -e ../release; then printf second >> edit; exit 0; fi; sleep 0.05; done",
        ]);
        cmd.spawn()
    }).await?;
    let args: Args = serde_json::from_value(serde_json::json!({
        "command": "printf first > edit; sleep 20",
        "editing": ["edit"]
    }))?;
    g.track(Local::new(1).execute(&args, &root, &dir, &dir.join("out"), &cancel))
        .await?;
    anyhow::bail!("expected parent to terminate owner")
}

async fn kill_writer(dir: &FsPath, sid: Uuid) -> Result<u64> {
    fs::write(dir.join("sid"), sid.to_string())?;
    let mut child = Process::new(std::env::current_exe()?)
        .args([
            "--exact",
            "peer::roster::gate::worker::tests::crash::writer_process",
            "--nocapture",
        ])
        .env(CHILD, dir)
        .spawn()?;
    let deadline = Instant::now() + WAIT;
    while fs::read(dir.join("work/edit")).unwrap_or_default() != b"first" {
        ensure!(child.try_wait()?.is_none(), "child exited before editing");
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            anyhow::bail!("no Bash writer");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let token = fs::read_to_string(dir.join("token"))?.parse()?;
    let quiet = writers::quiet(token, sid);
    child.kill()?;
    child.wait()?;
    ensure!(!quiet?, "running writer was not tracked");
    Ok(token)
}

#[tokio::test]
async fn interrupted_writer_waits_for_children_and_reverification() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let resolved = crate::session::undo::resolved(dir.path())?;
    let home = resolved.as_path();
    let root = home.join("work");
    fs::create_dir(&root)?;
    let mut survivor = PeerHandle::connect(home, &root, Uuid::new_v4()).await?;
    let mut view = survivor.view().await?;
    let victim = Uuid::new_v4();
    let token = kill_writer(home, victim).await?;
    tokio::time::timeout(
        WAIT,
        view.wait_for(|v| v.peers.iter().any(|p| p.paths == ["."])),
    )
    .await??;
    let old = survivor.observe().await?;
    let cancel = CancellationToken::new();
    let hash = <sha2::Sha256 as sha2::Digest>::digest(root.to_str().context("root")?);
    let git = home
        .join("snapshots")
        .join(format!("work-{}", &format!("{hash:x}")[..16]));
    fs::create_dir_all(&git)?;
    let lock = crate::storage::lock(&git.join("freehand.lock"))?;
    #[cfg(unix)]
    {
        // Force at least one sweep with no Git lock held. The orphan is
        // allowed to finish its last write even after its owner has died.
        drop(lock);
        tokio::time::sleep(SWEEP + CONTROL_RETRY).await;
        ensure!(!writers::quiet(token, victim)? && !git.join("HEAD").exists());
        assert!(
            survivor
                .reserve(&old, Paths::workspace(), Duration::ZERO, &cancel, || {})
                .await
                .is_err_and(|e| e.to_string().contains("timed out"))
        );
    }
    #[cfg(unix)]
    let lock = crate::storage::lock(&git.join("freehand.lock"))?;
    fs::write(home.join("release"), b"")?;
    let deadline = Instant::now() + WAIT;
    while !writers::quiet(token, victim)? {
        ensure!(Instant::now() < deadline, "orphan still active");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let blocked = survivor
        .reserve(
            &old,
            Paths::workspace(),
            SWEEP + CONTROL_RETRY,
            &cancel,
            || {},
        )
        .await;
    assert!(blocked.is_err_and(|e| e.to_string().contains("timed out")));
    drop(lock);
    let stale = survivor
        .reserve(&old, Paths::workspace(), WAIT, &cancel, || {})
        .await;
    assert!(stale.is_err_and(|e| e.to_string().contains("invalidated")));
    let fresh = survivor.observe().await?;
    assert!(fresh.alone());
    assert!(
        view.borrow()
            .departures
            .iter()
            .any(|(_, sid)| sid == &victim.to_string())
    );
    survivor
        .reserve(&fresh, Paths::workspace(), WAIT, &cancel, || {})
        .await?
        .complete(None)
        .await?;
    let db = git2::Repository::open(&git)?;
    let tree = db.head()?.peel_to_tree()?;
    let blob = db.find_blob(tree.get_path(FsPath::new("edit"))?.id())?;
    assert_eq!(blob.content(), fs::read(root.join("edit"))?);
    #[cfg(unix)]
    assert_eq!(blob.content(), b"firstsecond");
    #[cfg(windows)]
    assert_eq!(blob.content(), b"first");
    survivor.leave().await?;
    Ok(())
}

#[tokio::test]
async fn restart_after_sole_writer_crash_rechecks_before_resume() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let resolved = crate::session::undo::resolved(dir.path())?;
    let home = resolved.as_path();
    let root = home.join("work");
    fs::create_dir(&root)?;
    let sid = Uuid::new_v4();
    kill_writer(home, sid).await?;
    #[cfg(unix)]
    assert!(PeerHandle::connect(home, &root, sid).await.is_err());
    fs::write(home.join("release"), b"")?;
    let mut restarted = PeerHandle::connect(home, &root, sid).await?;
    assert!(restarted.observe().await?.alone());
    ensure!(home.join("snapshots").exists(), "missing verification");
    restarted.leave().await
}

// Keep the exact native descriptor (including the published permissions),
// but let iceoryx destroy all its volatile backing. No /dev/shm assumptions.
fn preserve_roster(home: &FsPath) -> Result<impl FnOnce() -> Result<PathBuf>> {
    let services = home.join("peers/iox2/services");
    let path = fs::read_dir(services)?
        .flatten()
        .map(|entry| entry.path())
        .find(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("/roster")))
        .context("missing roster descriptor")?;
    let saved = home.join("saved-roster");
    fs::hard_link(&path, &saved)?;
    Ok(move || {
        ensure!(!path.exists(), "roster still owned");
        fs::rename(saved, &path)?;
        Ok(path)
    })
}

#[tokio::test]
async fn orphaned_roster_preserves_possible_survivor_then_recovers_once() -> Result<()> {
    use crate::peer::roster::{named_node, open};
    use crate::{
        agent::Agent,
        auth::{Auth, BASE, Settings},
        session::{Mode, Session, undo},
    };
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir()?;
    let home = undo::resolved(dir.path())?;
    let root = home.join("work");
    fs::create_dir(&root)?;
    let hash = Sha256::digest(root.to_str().context("root")?);
    let scope = format!("fh/{}", &format!("{hash:x}")[..16]);
    let name = format!("{scope}/roster").as_str().try_into()?;
    for _ in 0..3 {
        let owner = named_node(&home, &format!("{scope}/{}", Uuid::new_v4()))?;
        let board = open(&owner, &name)?;
        let restore = preserve_roster(&home)?;
        drop(board);
        let path = restore()?;
        let before = fs::read(&path)?;
        let settings = Settings::new(home.clone(), BASE.into(), Auth::Api, None)?;
        let session = Session::open(
            &home,
            &root,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let mut agent = Agent::new(settings, session, String::new());
        agent.join_workspace().await?;
        assert!(agent.peer_view().is_none() && agent.peering_warning().is_some());
        agent.restore(vec![], async |_| Ok(())).await?;
        assert!(agent.settings.peering);
        assert_eq!(fs::read(&path)?, before);
        drop(owner);
        // Independent clients race to repair the same descriptor. Both must
        // observe the other, not two independent single-member rosters.
        let (a, b) = tokio::try_join!(
            PeerHandle::connect(&home, &root, Uuid::new_v4()),
            PeerHandle::connect(&home, &root, Uuid::new_v4()),
        )?;
        let (mut a, mut b) = (a, b);
        assert!(!a.observe().await?.alone() && !b.observe().await?.alone());
        b.leave().await?;
        a.leave().await?;
        assert!(!path.exists());
        for kind in ["nodes", "services"] {
            assert!(
                fs::read_dir(home.join("peers/iox2").join(kind))?
                    .next()
                    .is_none()
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn orphaned_roster_waits_for_surviving_writer_without_state() -> Result<()> {
    use crate::peer::roster::named_node;
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir()?;
    let home = crate::session::undo::resolved(dir.path())?;
    let root = home.join("work");
    fs::create_dir(&root)?;
    let sid = Uuid::new_v4();
    let command = kill_writer(&home, sid).await?;
    let hash = Sha256::digest(root.to_str().context("root")?);
    let scope = format!("fh/{}", &format!("{hash:x}")[..16]);
    let restore = preserve_roster(&home)?;
    let node = named_node(&home, "test")?;
    for service in [format!("{scope}/roster"), format!("{scope}/s/{sid}")] {
        // SAFETY: the only owner of the isolated test services was killed
        // and reaped. Its orphaned Bash child has no IPC ports.
        unsafe {
            node.force_remove_service(&service.as_str().try_into()?, MessagingPattern::Blackboard)?;
        }
    }
    let path = restore()?;
    let result = PeerHandle::connect(&home, &root, sid).await;
    fs::write(home.join("release"), b"")?;
    assert!(result.is_err_and(|e| e.to_string().contains("writer still active")));
    assert!(path.exists());
    let deadline = Instant::now() + WAIT;
    while !writers::quiet(command, sid)? {
        ensure!(Instant::now() < deadline, "orphan still active");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut restarted = PeerHandle::connect(&home, &root, sid).await?;
    assert!(restarted.observe().await?.alone());
    assert!(home.join("snapshots").exists());
    restarted.leave().await
}
