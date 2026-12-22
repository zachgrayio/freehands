//! Each participant is a separate test executable with a production agent, IPC
//! worker and session. Files in the temporary test root synchronize phases only;
//! intentions, membership, observations and reservations travel through IPC.
#[path = "../common/host.rs"]
mod host;
mod model;
mod packages;
use anyhow::{Context, Result, ensure};
use freehands::{
    agent::Agent,
    auth::{Auth, Settings},
    peer,
    session::{Mode, Session},
};
use std::{
    fs,
    process::{Child, Command as Process, Stdio},
    time::Instant,
};
use std::{path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};

const CHILD: &str = "FREEHANDS_STRESS_INDEX";
// Windows runners spawn Git for Windows and Git Bash for the checkpoint and
// terminal fixtures. Allow for process startup across 16 peers, while still
// bounding each phase independently of the whole test's watchdog.
const WAIT: Duration = Duration::from_secs(if cfg!(windows) { 45 } else { 20 });
const RUN_TIMEOUT: Duration = Duration::from_secs(if cfg!(windows) { 240 } else { 90 });
struct Group {
    dir: PathBuf,
    i: usize,
    n: usize,
}
impl Group {
    async fn barrier(&self, phase: &str) -> Result<()> {
        eprintln!("stage: {phase}");
        let mark = |i| self.dir.join(format!("{phase}-{i}"));
        fs::write(mark(self.i), [])?;
        let start = Instant::now();
        while !(0..self.n).all(|i| mark(i).exists()) {
            ensure!(
                start.elapsed() < WAIT,
                "agent {} timed out at {phase}",
                self.i
            );
            sleep(Duration::from_millis(8)).await;
        }
        Ok(())
    }
    async fn run(&self) -> Result<()> {
        let root = self.dir.join("workspace");
        let home = self.dir.join("home");
        let mut model = model::Model::bind().await?;
        let mut settings = Settings::new(
            home.clone(),
            model.url()?,
            Auth::Api,
            Some("test-only".into()),
        )?;
        let mut s = Session::open(
            &home,
            &root,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        s.save().await?;
        let note = s.dir.join("outbox.md");
        let session_id = s.meta.id.clone();
        let mut agent = Agent::new(settings.clone(), s, String::new());
        self.barrier("start").await?;
        agent.join_workspace().await.context("joining workspace")?;
        let mut view = agent.peer_view().context("no watch")?;
        let i = self.i;
        let ids = || (0..self.n).filter(|j| *j != i);
        self.barrier("joined").await?;
        if self.dir.join("workspace/case0").exists() {
            self.packages(&mut model, &mut agent).await?;
            drop(agent);
            eprintln!("stage: stopped");
            return Ok(());
        }
        for round in 0..4 {
            // A fast sender can finish while another participant is still drafting.
            // Include every request in the observation window, not just the last two.
            let mut tails = Vec::new();
            let intent =
                |j| format!("plan-{j:02}-v{round}: migrate pkg{j} to retain compatibility");
            if round == 2 {
                for revision in 0..20 {
                    fs::write(
                        &note,
                        format!("draft-{i}-{revision}{}", ".".repeat(revision)),
                    )?;
                    tails.push(model.turn(&mut agent, None).await?);
                }
            }
            fs::write(&note, intent(i))?;
            tails.push(model.turn(&mut agent, None).await?);
            let diagnostics = view.clone();
            match timeout(
                WAIT,
                view.wait_for(|v| {
                    v.peers.len() == self.n - 1
                        && ids().all(|j| v.peers.iter().any(|r| r.markdown == intent(j)))
                }),
            )
            .await
            {
                Ok(r) => drop(r.context("worker stopped during broadcast")?),
                Err(_) => anyhow::bail!(
                    "agent {i} missing intents in {round}: {:?}",
                    diagnostics
                        .borrow()
                        .peers
                        .iter()
                        .map(|r| &r.markdown)
                        .collect::<Vec<_>>()
                ),
            }
            tails.push(model.turn(&mut agent, None).await?);
            let tail = tails.join(
                "
",
            );
            ensure!(
                ids().all(|j| tail.contains(&intent(j))),
                "incomplete digest on {i}: {tail}"
            );

            ensure!(
                view.borrow()
                    .peers
                    .iter()
                    .all(|p| p.generation == 0 && p.paths.is_empty()),
                "note generated an edit"
            );
            self.barrier(&format!("seen{round}")).await?;
        }
        // Saturate the note budget. The watch and the CLI must still expose
        // the complete current note even when a tail can only include an ID.
        let full = |j| format!("{j:02}: {}", "λ".repeat(510));
        fs::write(&note, full(i))?;
        model.turn(&mut agent, None).await?;
        timeout(
            WAIT,
            view.wait_for(|v| ids().all(|j| v.peers.iter().any(|p| p.markdown == full(j)))),
        )
        .await
        .context("full-size replacements")??;
        self.barrier("full").await?;
        if i == 0 {
            let public = peer::run(&home, &root, peer::Command::List)?;
            let rows: Vec<serde_json::Value> = serde_json::from_str(&public)?;
            ensure!(
                rows.len() == self.n
                    && (0..self.n).all(|j| rows.iter().any(|r| r["outbox_md"] == full(j)
                        && r["generation"] == 0
                        && r["excerpts"] == serde_json::json!([]))),
                "incomplete public snapshot"
            );
        }
        self.barrier("queried").await?;
        agent.peers(&format!("say handoff-{i:02}")).await?;
        timeout(
            WAIT,
            view.wait_for(|v| {
                ids().all(|j| {
                    v.peers
                        .iter()
                        .any(|p| p.notes.last() == Some(&format!("handoff-{j:02}")))
                })
            }),
        )
        .await
        .context("handoff broadcast")??;
        // The maximum-size plans must not crowd out the short handoffs.
        let tail = model.turn(&mut agent, None).await?;
        ensure!(
            ids().all(|j| tail.contains(&format!("handoff-{j:02}")))
                && !tail.contains(&format!("handoff-{i:02}")),
            "missing or echoed handoff: {tail}"
        );
        self.barrier("handoffs").await?;
        if i == 0 && self.n == 16 {
            let extra = Session::open(
                &home,
                &root,
                Mode::Local,
                "model".into(),
                "low".into(),
                None,
            )?;
            let mut overflow = Agent::new(settings.clone(), extra, String::new());
            ensure!(
                overflow.join_workspace().await.is_err(),
                "admitted member 17"
            );
        }
        self.barrier("capacity").await?;
        // Half the agents restart with the same session IDs. Wait for surviving
        // readers to observe departures before resuming those IDs.
        let old = view.borrow().peers.clone();
        if i % 2 == 1 {
            eprintln!("stage: restart");
            drop(agent);
            self.barrier("retired").await?;
            let session = Session::open(
                &home,
                &root,
                Mode::Local,
                "model".into(),
                "low".into(),
                Some(&session_id),
            )?;
            model = model::Model::bind().await?;
            settings = Settings::new(
                home.clone(),
                model.url()?,
                Auth::Api,
                Some("test-only".into()),
            )?;
            agent = Agent::new(settings, session, String::new());
            agent.join_workspace().await.context("rejoin")?;
            view = agent.peer_view().context("no watch on rejoin")?;
        } else {
            timeout(
                WAIT,
                view.wait_for(|v| v.peers.len() == self.n.div_ceil(2) - 1),
            )
            .await
            .context("partial departure")??;
            self.barrier("retired").await?;
        }
        self.barrier("rejoined").await?;
        timeout(
            WAIT,
            view.wait_for(|v| {
                v.peers.len() == self.n - 1
                    && old.iter().all(|p| {
                        let restarted = ids().any(|j| j % 2 == 1 && p.markdown == full(j));
                        v.peers.iter().any(|q| {
                            q.id == p.id
                                && if restarted {
                                    q.instance != p.instance
                                        && q.markdown.is_empty()
                                        && q.notes.is_empty()
                                } else {
                                    q.instance == p.instance && q.markdown == p.markdown
                                }
                        })
                    })
            }),
        )
        .await
        .context("stale context or missing late-join snapshot")??;
        self.barrier("reconciled").await?;
        let file = format!("own-{i}.txt");
        agent
            .restore(vec![file.clone()], async |_| {
                fs::write(root.join(&file), "done")?;
                self.barrier("all-editing").await
            })
            .await
            .context("disjoint admission")?;
        self.barrier("verified").await?;
        // Keep the writer's path reserved until every peer has read that
        // same file. Waiting for the writer here would deadlock the barrier.
        if i == 0 {
            agent
                .restore(vec![file.clone()], async |_| {
                    self.barrier("holding").await?;
                    self.barrier("reads-complete").await
                })
                .await?;
            timeout(
                WAIT,
                view.wait_for(|v| {
                    v.peers.len() == self.n - 1
                        && v.peers
                            .iter()
                            .all(|p| p.markdown.trim() == "Read during edit" && p.paths.is_empty())
                }),
            )
            .await
            .context("missing read plan")??;
        } else {
            self.barrier("holding").await?;
            timeout(
                WAIT,
                view.wait_for(|v| v.peers.iter().any(|p| p.paths == ["own-0.txt"])),
            )
            .await??;
            model.read(&mut agent).await?;
            self.barrier("reads-complete").await?;
        }
        self.barrier("released").await?;
        model.turn(&mut agent, Some(self)).await?;
        self.barrier("settled").await?;
        ensure!(
            fs::read_to_string(root.join("winner"))?.lines().count() == 1,
            "expected one writer"
        );
        fs::remove_file(note)?;
        model.turn(&mut agent, None).await?;
        timeout(
            WAIT,
            view.wait_for(|v| {
                v.peers.len() == self.n - 1
                    && v.peers
                        .iter()
                        .all(|q| q.markdown.is_empty() && q.paths.is_empty())
            }),
        )
        .await
        .context("withdrawal")??;
        self.barrier("cleared").await?;
        if i == 0 {
            timeout(WAIT, view.wait_for(|v| v.peers.is_empty()))
                .await
                .context("departure")??;
            ensure!(model.turn(&mut agent, None).await?.contains("exited"));

            ensure!(model.turn(&mut agent, None).await?.is_empty());
        }
        eprintln!("stage: shutdown");
        drop(agent);
        eprintln!("stage: stopped");
        Ok(())
    }
}

#[tokio::test]
async fn participant() -> Result<()> {
    let Ok(i) = std::env::var(CHILD) else {
        return Ok(());
    };
    let group = Group {
        dir: std::env::current_dir()?,
        i: i.parse()?,
        n: std::env::var("FREEHANDS_STRESS_COUNT")?.parse()?,
    };
    group
        .run()
        .await
        .with_context(|| format!("participant {i}"))
}

struct Children(Vec<Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
#[test]
fn concurrent_agents() -> Result<()> {
    let n = std::env::var("FREEHANDS_STRESS_COUNT").map_or(Ok(12), |s| s.parse::<usize>())?;
    ensure!((2..=16).contains(&n));
    run(n, false)
}

// Reuse the same test binary for the extra Unix CI trials. Run them in
// sequence so the load on the machine is always one group of peers.
#[cfg(unix)]
#[test]
#[ignore = "extended peer stress; run explicitly on Unix"]
fn capacity_rollover() -> Result<()> {
    for n in [16, 12, 16] {
        run(n, false).with_context(|| format!("stress with {n} peers"))?;
    }
    Ok(())
}

#[test]
fn adapter_migrations() -> Result<()> {
    run(4, true)
}

fn run(n: usize, packages: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("workspace"))?;
    fs::create_dir(root.join("home"))?;
    if packages {
        packages::setup(root, n)?;
    }
    let mut children = Children(vec![]);
    for i in 0..n {
        let log = fs::File::create(root.join(format!("{i}.log")))?;
        children.0.push(
            Process::new(std::env::current_exe()?)
                .current_dir(root)
                .args(["--exact", "participant", "--nocapture"])
                .env(CHILD, i.to_string())
                .env("FREEHANDS_STRESS_COUNT", n.to_string())
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()?,
        );
    }
    let start = Instant::now();
    loop {
        let mut running = false;
        for (i, child) in children.0.iter_mut().enumerate() {
            match child.try_wait()? {
                None => running = true,
                Some(status)
                    if !status.success() || !root.join(format!("cleared-{i}")).exists() =>
                {
                    let log = fs::read_to_string(root.join(format!("{i}.log")))?;
                    anyhow::bail!(
                        "child {i}: {status}\n{}",
                        &log[log.ceil_char_boundary(log.len().saturating_sub(2400))..]
                    );
                }
                Some(_) => (),
            }
        }
        if !running {
            for i in 0..n {
                let log = fs::read_to_string(root.join(format!("{i}.log")))?;
                ensure!(
                    !log.contains("Cannot confirm peer shutdown") && log.contains("stage: stopped"),
                    "child {i} did not shut down cleanly: {}",
                    &log[log.ceil_char_boundary(log.len().saturating_sub(1500))..]
                );
            }
            break;
        }
        if start.elapsed() >= RUN_TIMEOUT {
            for (i, child) in children.0.iter_mut().enumerate() {
                if child.try_wait()?.is_none() {
                    let log = fs::read_to_string(root.join(format!("{i}.log")))?;
                    let stage = log
                        .lines()
                        .rev()
                        .find(|s| s.starts_with("stage: "))
                        .unwrap_or("before registration");
                    eprintln!("child {i}, pid {}: {stage}", child.id());
                    eprintln!(
                        "{}",
                        &log[log.ceil_char_boundary(log.len().saturating_sub(640))..]
                    );
                }
            }
            anyhow::bail!("stress deadline");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if packages {
        packages::report(root, n)?;
    }
    Ok(())
}
