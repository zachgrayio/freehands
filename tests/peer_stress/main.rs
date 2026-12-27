//! Each participant is a separate test executable with a production agent, IPC
//! worker and session. A loopback barrier synchronizes test phases only;
//! intentions, membership, observations and reservations travel through IPC.
mod agent;
#[path = "../common/host.rs"]
mod host;
#[path = "../common/marker.rs"]
mod marker;
mod model;
mod packages;
use agent::Agent;
use anyhow::{Context, Result, ensure};
use freehands::peer;
use futures_util::{StreamExt, stream::FuturesUnordered};
use marker::wait_for_file;
use std::{fs, path::PathBuf, process::Stdio};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command as Process},
};

const CHILD: &str = "FREEHANDS_STRESS_INDEX";
const BARRIER: &str = "FREEHANDS_STRESS_BARRIER";

// One short loopback connection per arrival. A directory watcher for every
// participant at every phase exhausts Linux's per-user inotify instance limit.
async fn rendezvous(listener: TcpListener, n: usize) -> Result<()> {
    loop {
        let mut phase = None;
        let mut arrivals = Vec::with_capacity(n);
        for _ in 0..n {
            let (mut socket, _) = listener.accept().await?;
            let mut name = String::new();
            (&mut socket).take(64).read_to_string(&mut name).await?;
            ensure!(!name.is_empty() && name.len() < 64, "invalid barrier");
            ensure!(
                phase.get_or_insert_with(|| name.clone()) == &name,
                "out of phase: {phase:?} and {name}"
            );
            arrivals.push(socket);
        }
        for socket in &mut arrivals {
            socket.write_u8(1).await?;
        }
    }
}
struct Group {
    dir: PathBuf,
    i: usize,
    n: usize,
}
impl Group {
    async fn barrier(&self, phase: &str) -> Result<()> {
        eprintln!("stage: {phase}");
        let mut socket = TcpStream::connect(std::env::var(BARRIER)?).await?;
        socket.write_all(phase.as_bytes()).await?;
        socket.shutdown().await?;
        ensure!(socket.read_u8().await? == 1);
        if phase == "cleared" {
            fs::write(self.dir.join(format!("cleared-{}", self.i)), [])?;
        }
        Ok(())
    }
    async fn run(&self) -> Result<()> {
        let root = self.dir.join("workspace");
        let home = self.dir.join("home");
        let mut model = model::Model::bind().await?;
        self.barrier("start").await?;
        let (mut agent, session_id) = Agent::join(&home, &root, model.url()?, None)
            .await
            .context("joining workspace")?;
        let note = home.join("sessions").join(&session_id).join("outbox.md");
        let mut view = agent.peer_view().context("no watch")?;
        let i = self.i;
        let ids = || (0..self.n).filter(|j| *j != i);
        self.barrier("joined").await?;
        if self.dir.join("workspace/case0").exists() {
            self.packages(&mut model, &mut agent).await?;
            agent.stop().await?;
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
            view.wait_for(|v| {
                v.peers.len() == self.n - 1
                    && ids().all(|j| v.peers.iter().any(|r| r.markdown == intent(j)))
            })
            .await
            .context("worker stopped during broadcast")?;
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
        view.wait_for(|v| ids().all(|j| v.peers.iter().any(|p| p.markdown == full(j))))
            .await
            .context("full-size replacements")?;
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
        view.wait_for(|v| {
            ids().all(|j| {
                v.peers
                    .iter()
                    .any(|p| p.notes.last() == Some(&format!("handoff-{j:02}")))
            })
        })
        .await
        .context("handoff broadcast")?;
        // The maximum-size plans must not crowd out the short handoffs.
        let tail = model.turn(&mut agent, None).await?;
        ensure!(
            ids().all(|j| tail.contains(&format!("handoff-{j:02}")))
                && !tail.contains(&format!("handoff-{i:02}")),
            "missing or echoed handoff: {tail}"
        );
        self.barrier("handoffs").await?;
        if i == 0 && self.n == 16 {
            let refusal = Agent::join(&home, &root, model.url()?, None)
                .await
                .err()
                .context("admitted member 17")?;
            ensure!(
                refusal.to_string() == "participant refused membership",
                "unexpected failure: {refusal:#}"
            );
        }
        self.barrier("capacity").await?;
        // Half the agents restart with the same session IDs. Wait for surviving
        // readers to observe departures before resuming those IDs.
        let old = view.borrow().peers.clone();
        if i % 2 == 1 {
            eprintln!("stage: restart");
            agent.stop().await?;
            self.barrier("retired").await?;
            model = model::Model::bind().await?;
            (agent, _) = Agent::join(&home, &root, model.url()?, Some(&session_id))
                .await
                .context("rejoin")?;
            view = agent.peer_view().context("no watch on rejoin")?;
        } else {
            view.wait_for(|v| v.peers.len() == self.n.div_ceil(2) - 1)
                .await
                .context("partial departure")?;
            self.barrier("retired").await?;
        }
        self.barrier("rejoined").await?;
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
        })
        .await
        .context("stale context or missing late-join snapshot")?;
        self.barrier("reconciled").await?;
        let file = format!("own-{i}.txt");
        agent
            .restore(&file, async || {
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
                .restore(&file, async || {
                    self.barrier("holding").await?;
                    self.barrier("reads-complete").await
                })
                .await?;
            view.wait_for(|v| {
                v.peers.len() == self.n - 1
                    && v.peers
                        .iter()
                        .all(|p| p.markdown.trim() == "Read during edit" && p.paths.is_empty())
            })
            .await
            .context("missing read plan")?;
        } else {
            self.barrier("holding").await?;
            view.wait_for(|v| v.peers.iter().any(|p| p.paths == ["own-0.txt"]))
                .await?;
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
        view.wait_for(|v| {
            v.peers.len() == self.n - 1
                && v.peers
                    .iter()
                    .all(|q| q.markdown.is_empty() && q.paths.is_empty())
        })
        .await
        .context("withdrawal")?;
        self.barrier("cleared").await?;
        if i == 0 {
            view.wait_for(|v| v.peers.is_empty())
                .await
                .context("departure")?;
            ensure!(model.turn(&mut agent, None).await?.contains("exited"));

            ensure!(model.turn(&mut agent, None).await?.is_empty());
        }
        eprintln!("stage: shutdown");
        agent.stop().await?;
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

#[tokio::test]
async fn concurrent_agents() -> Result<()> {
    let n = std::env::var("FREEHANDS_STRESS_COUNT").map_or(Ok(12), |s| s.parse::<usize>())?;
    ensure!((2..=16).contains(&n));
    run(n, false).await
}

// Reuse the same test binary for the extra Unix CI trials. Run them in
// sequence so the load on the machine is always one group of peers.
#[cfg(unix)]
#[tokio::test]
#[ignore = "extended peer stress; run explicitly on Unix"]
async fn capacity_rollover() -> Result<()> {
    for n in [16, 12, 16] {
        run(n, false)
            .await
            .with_context(|| format!("stress with {n} peers"))?;
    }
    Ok(())
}

#[tokio::test]
async fn adapter_migrations() -> Result<()> {
    run(4, true).await
}

async fn run(n: usize, packages: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("workspace"))?;
    fs::create_dir(root.join("home"))?;
    if packages {
        packages::setup(root, n)?;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut children = Vec::<Child>::new();
    for i in 0..n {
        let log = fs::File::create(root.join(format!("{i}.log")))?;
        let mut process = Process::new(std::env::current_exe()?);
        if option_env!("FH_BLOOD_STRESS").is_some() {
            process.env("FH_STRESS_PARTICIPANT", host::executable());
        }
        children.push(
            process
                .current_dir(root)
                .args(["--exact", "participant", "--nocapture"])
                .env(BARRIER, listener.local_addr()?.to_string())
                .env(CHILD, i.to_string())
                .env("FREEHANDS_STRESS_COUNT", n.to_string())
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .kill_on_drop(true)
                .spawn()?,
        );
    }
    // Observe exits in completion order. A failed participant may leave all
    // others blocked at a barrier, so never wait for children in index order.
    let result = tokio::select! {
        result = rendezvous(listener, n) => result,
        result = observe(&mut children, root) => result,
    };
    if let Err(error) = result {
        for child in &mut children {
            let _ = child.kill().await;
        }
        return Err(error);
    }
    if packages {
        packages::report(root, n)?;
    }
    Ok(())
}

async fn observe(children: &mut [Child], root: &std::path::Path) -> Result<()> {
    let mut exits = children
        .iter_mut()
        .enumerate()
        .map(|(i, child)| async move { (i, child.wait().await) })
        .collect::<FuturesUnordered<_>>();
    while let Some((i, status)) = exits.next().await {
        let status = status?;
        let log = fs::read_to_string(root.join(format!("{i}.log")))?;
        ensure!(
            status.success()
                && root.join(format!("cleared-{i}")).exists()
                && !log.contains("Cannot confirm peer shutdown")
                && log.contains("stage: stopped"),
            "child {i}: {status}\n{}",
            &log[log.ceil_char_boundary(log.len().saturating_sub(2400))..]
        );
    }
    Ok(())
}
