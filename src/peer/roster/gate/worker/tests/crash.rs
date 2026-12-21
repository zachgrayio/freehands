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
