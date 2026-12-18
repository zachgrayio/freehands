//! Same-process ACP topology. Run separately so the process counters include
//! no other tests. Cross-process delivery is exercised in tests/peer_stress.
use super::*;
use crate::{
    auth::{Auth, BASE},
    shell::{Args, Local, Runner},
};
use anyhow::ensure;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
fn resources() -> Result<(f64, u64, u64)> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t is a writable timespec for the current process clock.
    ensure!(unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) } == 0);
    let mut private = 0;
    let mut shared = 0;
    for line in std::fs::read_to_string("/proc/self/smaps_rollup")?.lines() {
        let mut fields = line.split_whitespace();
        let sum = match fields.next() {
            Some("Private_Clean:" | "Private_Dirty:") => &mut private,
            Some("Shared_Clean:" | "Shared_Dirty:") => &mut shared,
            _ => continue,
        };
        *sum += fields
            .next()
            .context("missing memory size")?
            .parse::<u64>()?;
    }
    Ok((t.tv_sec as f64 + t.tv_nsec as f64 / 1e9, private, shared))
}

#[cfg(windows)]
fn resources() -> Result<(f64, u64, u64)> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::K32QueryWorkingSet,
            SystemInformation::{GetSystemInfo, SYSTEM_INFO},
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
    };
    let mut times = [FILETIME::default(); 4];
    let mut pages = vec![0usize; 65536];
    let mut sys = SYSTEM_INFO::default();
    // SAFETY: All buffers are writable, sized in bytes and live for each
    // synchronous call. The process handle is the current process pseudo-handle.
    unsafe {
        GetSystemInfo(&mut sys);
        let process = GetCurrentProcess();
        ensure!(
            GetProcessTimes(
                process,
                &mut times[0],
                &mut times[1],
                &mut times[2],
                &mut times[3]
            ) != 0
        );
        ensure!(
            K32QueryWorkingSet(
                process,
                pages.as_mut_ptr().cast(),
                size_of_val(pages.as_slice()) as u32
            ) != 0
        );
    }
    let seconds =
        |t: FILETIME| (((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64) as f64 / 1e7;
    // PSAPI_WORKING_SET_BLOCK::Shared is bit 8 (shareable, not share count).
    let count = pages[0];
    let shared = pages[1..][..count]
        .iter()
        .filter(|p| **p & 256 != 0)
        .count();
    let kib = |n: usize| n as u64 * sys.dwPageSize as u64 / 1024;
    Ok((
        seconds(times[2]) + seconds(times[3]),
        kib(count - shared),
        kib(shared),
    ))
}

fn pair(mut values: Vec<Duration>) -> String {
    if values.is_empty() {
        return "-".into();
    }
    values.sort_unstable();
    let us = |p: usize| values[(values.len() * p).div_ceil(100) - 1].as_secs_f64() * 1e6;
    format!("{:.1}/{:.1}", us(50usize), us(95))
}

#[tokio::test]
#[ignore = "release benchmark: run alone with --nocapture"]
async fn workspace_cost() -> Result<()> {
    eprintln!("PeerState={} bytes", size_of::<state::PeerState>());
    eprintln!(
        "sessions mode command_us checkpoint_us lock_us admit_us release_us notify_us cpu_pct private_KiB shared_KiB"
    );
    for n in [1, 2, 4, 8] {
        for enabled in [false, true] {
            sample(n, enabled).await?;
        }
    }
    Ok(())
}

async fn sample(n: usize, enabled: bool) -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let cwd = dir.path();
    let mut settings = Settings::new(home.path().into(), BASE.into(), Auth::Api, None)?;
    settings.peering = enabled;
    let mut sessions = Vec::new();
    let mut peers = Vec::new();
    for _ in 0..n {
        let s = Session::open(
            home.path(),
            cwd,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        if enabled {
            peers.push(Peering::connect(&s, &settings).await?);
        }
        sessions.push(s);
    }
    for p in &mut peers {
        p.prepare(Mode::Local).await?;
    }
    let session = &sessions[0];
    let repo = undo::Snapshots::new(session)?;
    let turn = repo.clone().checkpoint_for("benchmark", enabled).await?;
    let runner = Local::new(1);
    let args: Args =
        serde_json::from_str(r#"{"command":"true","description":"measure","editing":["a"]}"#)?;
    let cancel = CancellationToken::new();
    let (control, _) = Control::new();
    let mut observer = peers.get(1).map(|p| p.view.clone());
    let mut admit = vec![];
    let mut release = vec![];
    let mut notify = vec![];
    let mut check = vec![];
    let mut lock = vec![];
    let mut command = vec![];
    // One active session, n-1 idle. Exclude join, model and UI overhead.
    for i in 0..45 {
        let wait = repo.measure_lock().await?;
        let start = Instant::now();
        let mut acquisition = Duration::ZERO;
        let guard = if let Some(p) = peers.first_mut() {
            p.phase(session, "measure", None).await?;
            let t = Instant::now();
            let g = p.claim(&args.editing, &control).await?;
            acquisition = t.elapsed();
            Some(g)
        } else {
            None
        };
        let t = Instant::now();
        let from = turn.boundary().await?;
        let before = t.elapsed();
        let (_, code) = runner
            .execute(
                &args,
                cwd,
                &session.dir,
                &session.dir.join("result"),
                &cancel,
            )
            .await?;
        ensure!(code == 0);
        let t = Instant::now();
        let (_, change) = turn.verified(&from, enabled, Some(&args.editing)).await?;
        let checkpoint = before + t.elapsed();
        ensure!(change.observed.is_empty());
        if let Some(g) = guard {
            let t = Instant::now();
            g.complete(None).await?;
            let completion = t.elapsed();
            peers[0].phase(session, "running", None).await?;
            if i >= 5 {
                admit.push(acquisition);
                release.push(completion);
            }
        }
        if i >= 5 {
            command.push(start.elapsed());
            check.push(checkpoint);
            lock.push(wait);
        }
        if let Some(v) = &mut observer {
            let note = format!("plan-{i}");
            let t = Instant::now();
            peers[0].phase(session, &note, None).await?;
            tokio::time::timeout(
                Duration::from_secs(5),
                v.wait_for(|view| view.peers.iter().any(|p| p.phase == note)),
            )
            .await??;
            if i >= 5 {
                notify.push(t.elapsed());
            }
        }
    }
    let t = Instant::now();
    let (before, _, _) = resources()?;
    tokio::time::sleep(Duration::from_millis(4200)).await;
    let (after, private, shared) = resources()?;
    let cpu = 100.0 * (after - before) / t.elapsed().as_secs_f64();
    eprintln!(
        "{n} {enabled} {} {} {} {} {} {} {cpu:.3} {private} {shared}",
        pair(command),
        pair(check),
        pair(lock),
        pair(admit),
        pair(release),
        pair(notify)
    );
    Ok(())
}
