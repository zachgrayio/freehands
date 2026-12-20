use super::*;
use Decision::{Clear, Conflict, Wait};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

fn start(home: &FsPath) -> Result<Participant> {
    let mut p = Participant::open(home, home, Uuid::new_v4())?;
    ensure!(p.register()?);
    Ok(p)
}
fn paths(home: &FsPath, name: &str) -> Result<Paths> {
    Paths::normalize(home, cfg!(windows), &[name])
}

#[test]
fn simultaneous_joins_require_coverage_of_the_current_roster() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut a = Participant::open(home, home, Uuid::new_v4())?;
    let early = a.live()?.context("Missing node scan")?;
    let mut b = Participant::open(home, home, Uuid::new_v4())?;
    let both = a.live()?.context("Missing second node scan")?;
    assert!(b.register_live(&both)?);
    assert!(!a.register_live(&early)?);
    assert_eq!(a.roster()?.count, 1);
    assert!(a.register_live(&both)?);
    assert!(!a.roster()?.ready());
    assert!(b.reconcile()?);
    assert!(a.reconcile()?);
    assert!(a.leave()? && b.leave()?);
    Ok(())
}

#[test]
fn idle_membership_changes_do_not_invalidate_tool_requests() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut a = start(home)?;
    let solo = a.observe()?.for_tools(false);
    let mut b = start(home)?;
    assert!(a.reconcile()? && b.reconcile()?);
    assert_eq!(
        a.admit(&solo, 1, Paths::workspace())?,
        Decision::Revalidated
    );
    assert!(a.complete(1, None)?);
    let paired = a.observe()?.for_tools(false);
    assert!(b.leave()? && a.reconcile()?);
    assert_eq!(a.admit(&paired, 2, Paths::reader())?, Decision::Revalidated);
    assert!(a.complete(2, None)?);
    assert!(a.leave()?);
    Ok(())
}

#[test]
fn admission_accounts_for_live_and_departed_writers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut a = start(home)?;
    let before = a.observe()?.for_tools(false);
    let mut b = start(home)?;
    assert!(a.reconcile()? && b.reconcile()?);
    let target = paths(home, "shared")?;
    let other = paths(home, "other")?;
    let write = |b: &mut Participant, id| -> Result<()> {
        assert_eq!(b.admit(&b.observe()?, id, target.clone())?, Clear);
        assert!(b.complete(id, Some(&target))?);
        Ok(())
    };
    write(&mut b, 1)?;
    assert_eq!(
        a.admit(&before, 2, target.clone())?,
        Conflict(Rejection::OverlappingChange)
    );
    assert_eq!(a.admit(&before, 3, other)?, Decision::Revalidated);
    assert!(a.complete(3, None)?);
    let observed = a.observe()?.for_tools(false);
    // A third idle member cannot erase an existing peer's intervening changes.
    let mut c = start(home)?;
    assert!(!a.reconcile()?); // B still owes an acknowledgement.
    assert!(b.reconcile()? && c.reconcile()?);
    assert!(c.leave()? && !a.reconcile()? && b.reconcile()?);
    assert_eq!(
        a.admit(&before, 4, target.clone())?,
        Conflict(Rejection::OverlappingChange)
    );
    assert!(b.leave()? && a.reconcile()?);
    // A writer that came and went between observations must not disappear.
    assert_eq!(
        a.admit(&before, 5, target.clone())?,
        Conflict(Rejection::DepartedWriter)
    );
    // But if we already saw its last generation, there is no new change.
    assert_eq!(
        a.admit(&observed, 6, target.clone())?,
        Decision::Revalidated
    );
    assert!(a.complete(6, None)?);
    let sid = Uuid::from_bytes(b.me.session);
    drop(b);
    let mut replacement = Participant::open(home, home, sid)?;
    assert!(replacement.register()? && a.reconcile()? && replacement.reconcile()?);
    write(&mut replacement, 7)?;
    assert_eq!(
        a.admit(&observed, 8, target)?,
        Conflict(Rejection::OverlappingChange)
    );
    assert!(replacement.leave()? && a.leave()?);
    Ok(())
}

#[test]
fn latest_reads_wait_for_writers_and_never_relax_write_checks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut a = start(home)?;
    let mut b = start(home)?;
    assert!(a.reconcile()? && b.reconcile()?);
    let seen = a.observe()?.for_tools(true);
    let file = paths(home, "shared")?;
    let read = Paths::reader();
    assert_eq!(b.admit(&b.observe()?, 1, file.clone())?, Clear);
    assert_eq!(a.admit(&seen, 2, read.clone())?, Wait);
    assert!(b.complete(1, Some(&file))?);
    let stale = Conflict(Rejection::OverlappingChange);
    assert_eq!(
        a.admit(&seen.clone().for_tools(false), 3, read.clone())?,
        stale
    );
    assert_eq!(a.admit(&seen, 4, file.clone())?, stale);
    assert_eq!(a.admit(&seen, 5, Paths::workspace())?, stale);
    assert_eq!(b.admit(&b.observe()?, 6, file.clone())?, Clear);
    assert_eq!(a.admit(&seen, 7, read.clone())?, Wait);
    assert!(b.complete(6, None)?);
    assert_eq!(a.admit(&seen, 8, read.clone())?, Decision::Revalidated);
    assert_eq!(b.admit(&b.observe()?, 9, file.clone())?, Wait);
    assert!(a.complete(8, None)?);
    assert_eq!(b.admit(&b.observe()?, 10, file)?, Clear);
    assert!(b.complete(10, Some(&Paths::workspace()))?);
    assert_eq!(a.admit(&seen, 11, read)?, stale);
    assert!(b.leave()? && a.leave()?);
    Ok(())
}

#[test]
fn solo_dispatch_and_membership_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut a = start(home)?;
    let solo = a.observe()?;
    assert_eq!(a.admit(&solo, 1, paths(home, "one")?)?, Clear);
    let mut b = start(home)?;
    assert!(!b.reconcile()?);
    assert!(b.observe().is_err());
    assert!(a.reconcile()?);
    assert!(b.reconcile()?);
    let paired = b.observe()?;
    assert_eq!(b.admit(&paired, 2, paths(home, "two")?)?, Wait);
    assert!(a.leave().is_err());
    assert!(a.complete(1, Some(&paths(home, "one")?))?);
    assert_eq!(
        a.admit(&solo, 3, paths(home, "one")?)?,
        Conflict(Rejection::MembershipChanged)
    );
    assert_eq!(
        b.admit(&paired, 4, paths(home, "one")?)?,
        Conflict(Rejection::OverlappingChange)
    );
    assert_eq!(b.admit(&paired, 5, paths(home, "two")?)?, Clear);
    assert!(b.complete(5, None)?);
    assert!(a.leave()?);
    drop(a);
    assert!(b.reconcile()?);
    assert_eq!(
        b.admit(&paired, 6, paths(home, "two")?)?,
        Conflict(Rejection::MembershipChanged)
    );
    assert!(b.leave()?);
    Ok(())
}

#[test]
fn completion_before_ack_does_not_resurrect_reservation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut a = start(dir.path())?;
    assert_eq!(a.admit(&a.observe()?, 1, Paths::workspace())?, Clear);
    let mut b = start(dir.path())?;
    assert!(a.complete(1, None)?);
    assert!(a.reconcile()?);
    assert!(b.reconcile()?);
    let w = b.observe()?;
    let slot = a.board.writer_builder().create()?;
    assert_eq!(b.admit(&w, 2, Paths::workspace())?, Wait);
    drop(slot);
    assert_eq!(b.admit(&w, 2, Paths::workspace())?, Clear);
    assert!(b.complete(2, None)?);
    assert!(b.leave()? && a.leave()?);
    Ok(())
}

const CHILD: &str = "FREEHANDS_GATE_TEST_PEER";
const AUTH: &str = "src/auth/mod.rs";
const CONFIG: &str = "src/config.rs";

#[test]
fn subprocess_peer() -> Result<()> {
    let Some(home) = std::env::var_os(CHILD) else {
        return Ok(());
    };
    let home = FsPath::new(&home);
    let mut b = start(home)?;
    let mut lines = std::io::stdin().lock().lines();
    let mut step = |s: &str| -> Result<()> {
        println!("GATE:{s}");
        std::io::stdout().flush()?;
        ensure!(lines.next().context("Parent closed")?? == "next");
        Ok(())
    };
    if std::env::var_os("FREEHANDS_TEST_MONITOR_PROBE").is_some() {
        // Emulate a Windows F_GETLK probe long enough for the parent to scan.
        // Keep the real state lock held and never touch the peer's data.
        let cfg = &b.node.config().global;
        let name = format!(
            "{}{}{}_owner_lock",
            cfg.prefix,
            b.node.id().value(),
            cfg.node.monitor_suffix
        );
        let path = FsPath::new(cfg.node_dir().as_str()).join(name);
        let probe = std::fs::File::options().write(true).open(path)?;
        #[cfg(windows)]
        probe.try_lock()?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: probe is open for writing until after the handshake.
            if unsafe { libc::lockf(probe.as_raw_fd(), libc::F_TLOCK, 0) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        step("probing")?;
        drop(probe);
    }
    step("registered")?;
    ensure!(b.reconcile()?);
    let seen = b.observe()?;
    if let Ok(mode) = std::env::var("FREEHANDS_GATE_CRASH") {
        if mode == "editing" {
            assert_eq!(b.admit(&seen, 10, paths(home, AUTH)?)?, Clear);
        }
        let _tracker = if mode == "epoch" {
            let w = crate::shell::writers::Writers::new(Uuid::from_bytes(b.me.session))?;
            assert_eq!(b.admit(&seen, w.id, paths(home, AUTH)?)?, Clear);
            Some(w)
        } else {
            None
        };
        step("ready")?;
        anyhow::bail!("Expected termination")
    }
    assert_eq!(b.admit(&seen, 10, paths(home, AUTH)?)?, Wait);
    assert_eq!(b.admit(&seen, 11, paths(home, CONFIG)?)?, Clear);
    step("editing")?;
    ensure!(b.complete(11, None)?);
    assert_eq!(
        b.admit(&seen, 12, paths(home, AUTH)?)?,
        Conflict(Rejection::OverlappingChange)
    );
    assert_eq!(b.admit(&b.observe()?, 13, paths(home, AUTH)?)?, Clear);
    ensure!(b.complete(13, None)?);
    ensure!(b.leave()?);
    Ok(())
}

#[test]
fn cross_process_disjoint_overlap_and_stale() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut a = start(home)?;
    let mut c = start(home)?;
    let mut child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "peer::roster::gate::tests::subprocess_peer",
            "--nocapture",
        ])
        .env(CHILD, home)
        .env("FREEHANDS_TEST_MONITOR_PROBE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("child stdout")?).lines();
    let mut step = |s: &str| -> Result<()> {
        let expected = format!("GATE:{s}");
        ensure!(
            lines
                .by_ref()
                .map_while(Result::ok)
                .any(|l| l.contains(&expected)),
            "Missing {expected}"
        );
        Ok(())
    };
    let mut input = child.stdin.take().context("child stdin")?;
    step("probing")?;
    let mut suspect = None;
    Node::<Ipc>::list(a.node.config(), |n| {
        if let NodeState::Dead(d) = n {
            suspect = Some(d);
        }
        CallbackProgression::Continue
    })?;
    let suspect = suspect.context("Expected an overlapping owner probe to look dead")?;
    writeln!(input, "next")?;
    step("registered")?;
    assert!(!recovery::confirmed_dead(&a.node, &suspect)?);
    assert!(
        a.roster()?
            .position(suspect.id().value().to_be_bytes())
            .is_ok()
    );
    assert!(!a.reconcile()?);
    assert!(c.reconcile()?);
    let watermark = c.observe()?;
    assert_eq!(a.admit(&a.observe()?, 1, paths(home, "src/auth")?)?, Clear);
    writeln!(input, "next")?;
    step("editing")?;
    for file in [AUTH, CONFIG] {
        assert_eq!(c.admit(&watermark, 2, paths(home, file)?)?, Wait);
    }
    assert!(a.complete(1, Some(&paths(home, AUTH)?))?);
    assert_eq!(
        c.admit(&watermark, 3, paths(home, "src")?)?,
        Conflict(Rejection::OverlappingChange)
    );
    writeln!(input, "next")?;
    assert!(child.wait()?.success());
    assert!(c.leave()? && a.leave()?);
    Ok(())
}

#[test]
fn death_in_idle_legacy_edit_and_unacknowledged_epoch() -> Result<()> {
    use super::recovery::Sweep;
    for mode in ["idle", "editing", "epoch"] {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let mut a = start(home)?;
        let mut child = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "peer::roster::gate::tests::subprocess_peer",
                "--nocapture",
            ])
            .env(CHILD, home)
            .env("FREEHANDS_GATE_CRASH", mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut lines = BufReader::new(child.stdout.take().context("child stdout")?).lines();
        ensure!(
            lines
                .by_ref()
                .map_while(Result::ok)
                .any(|s| s.contains("GATE:registered"))
        );
        assert!(a.reconcile()?);
        assert_eq!(a.sweep()?, Sweep::Healthy);
        let old = a.observe()?.for_tools(true);
        let removed = a.roster()?.entries()[1];
        let mut input = child.stdin.take().context("child stdin")?;
        writeln!(input, "next")?;
        ensure!(
            lines
                .by_ref()
                .map_while(Result::ok)
                .any(|s| s.contains("GATE:ready"))
        );
        if mode == "epoch" {
            // Force a join and leave while the writer is blocked, before it
            // acknowledges either membership change. Normal reads stay strict.
            let mut third = start(home)?;
            assert!(third.leave()?);
            assert!(!a.reconcile()?);
            assert!(a.peer(&a.roster()?, &removed).is_err());
        }
        child.kill()?;
        child.wait()?;
        let slot = a.board.writer_builder().create()?;
        assert_eq!(
            a.sweep()?,
            if mode != "idle" {
                Sweep::Interrupted(removed.instance)
            } else {
                Sweep::Retry
            }
        );
        drop(slot);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let status = loop {
            let status = a.sweep()?;
            if status != Sweep::Retry
                && !(mode == "epoch" && matches!(status, Sweep::Interrupted(_)))
            {
                break status;
            }
            ensure!(
                std::time::Instant::now() < deadline,
                "Death detection timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        if mode == "editing" {
            assert_eq!(status, Sweep::Interrupted(removed.instance));
            assert_eq!(a.sweep()?, status);
            assert_eq!(a.admit(&old, 1, paths(home, AUTH)?)?, Wait);
            assert_eq!(a.roster()?.count, 2);
        } else {
            assert_eq!(status, Sweep::Retired);
            assert!(a.reconcile()?);
            assert_eq!(a.sweep()?, Sweep::Healthy);
            assert_eq!(
                a.admit(&old, 1, paths(home, AUTH)?)?,
                Conflict(Rejection::Recovery)
            );
            let mut replacement = Participant::open(home, home, Uuid::from_bytes(removed.session))?;
            assert_ne!(replacement.me.instance, removed.instance);
            assert!(replacement.register()?);
            assert!(a.reconcile()? && replacement.reconcile()?);
            assert_eq!(a.sweep()?, Sweep::Healthy);
            assert_eq!(a.roster()?.count, 2);
            assert!(replacement.leave()?);
        }
        assert!(a.leave()?);
    }
    Ok(())
}

#[test]
fn malformed_roster_refuses_admission_without_replacement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut a = start(dir.path())?;
    let seen = a.observe()?;
    let valid = a.roster()?;
    for invalid in [
        Roster {
            version: PROTOCOL + 1,
            ..valid
        },
        Roster { count: 17, ..valid },
        Roster {
            workspace: [0; 16],
            ..valid
        },
        Roster {
            count: 2,
            members: [valid.members[0]; 16],
            ..valid
        },
    ] {
        let slot = a.board.writer_builder().create()?;
        slot.entry::<Roster>(&0)?.update_with_copy(invalid);
        drop(slot);
        assert!(a.admit(&seen, 1, Paths::workspace()).is_err());
        assert!(!a.state.busy());
        assert_eq!(a.view.get().revision, valid.revision);
    }
    let slot = a.board.writer_builder().create()?;
    slot.entry::<Roster>(&0)?.update_with_copy(valid);
    drop(slot);
    assert!(a.leave()?);
    Ok(())
}
