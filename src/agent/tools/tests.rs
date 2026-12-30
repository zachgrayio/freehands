use super::*;
use crate::{
    auth::{Auth, BASE, Settings},
    session::{Mode, undo},
    shell::Runner,
};
use serde_json::json;
use std::{path::Path, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

fn setup<R: Runner>(runner: R) -> Result<(tempfile::TempDir, Agent<R>)> {
    let dir = tempfile::tempdir()?;
    let cwd = dir.path().join("workspace");
    std::fs::create_dir(&cwd)?;
    let settings = Settings::new(dir.path().into(), BASE.into(), Auth::Api, None)?;
    let session = Session::open(
        dir.path(),
        &cwd,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    Ok((
        dir,
        Agent::with_runner(settings, session, String::new(), runner),
    ))
}

fn batch(s: &mut Session, commands: &[&str], inspections: &[usize]) -> Vec<Call> {
    commands.iter().enumerate().map(|(i, command)| {
        let action = if inspections.contains(&i) { "inspect" } else { "eval" };
        let mut args = json!({"action":action,"code":command});
        if *command == "echo declared" { args["editing"] = json!(["a.txt"]); }
        let index = s.items().len();
        s.push(json!({"type":"function_call", "name":"bash", "call_id":i.to_string(), "arguments":args.to_string()}));
        Call::Local(index)
    }).collect()
}

#[tokio::test]
async fn concurrent_local_reads() -> Result<()> {
    three_reads().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "wall-clock benchmark: run without competing builds or process-heavy tests"]
async fn concurrent_local_latency() -> Result<()> {
    let elapsed = three_reads().await?;
    eprintln!("3 local sleeps including session save: {elapsed:?}");
    assert!(elapsed < Duration::from_millis(850), "took {elapsed:?}");
    Ok(())
}

async fn three_reads() -> Result<Duration> {
    let (_dir, mut agent) = setup(shell::Local::new(3))?;
    let calls = batch(
        &mut agent.session,
        &[
            "sleep 0.3; echo a",
            "sleep 0.3; echo b",
            "sleep 0.3; echo c",
        ],
        &[0, 1, 2],
    );
    let (control, mut events) = Control::new();
    let start = Instant::now();
    agent.execute_tools(calls, &control, None).await?;
    let elapsed = start.elapsed();
    // Verify dispatch order independent of startup, checkpoint and disk latency.
    let mut started = Vec::new();
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Tool { id, .. } => started.push(id),
            Event::ToolResult { .. } => break,
            _ => (),
        }
    }
    assert_eq!(started, ["0", "1", "2"]);
    for (i, expected) in ["a", "b", "c"].iter().enumerate() {
        let item = &agent.session.items()[3 + i];
        assert_eq!(item["call_id"], i.to_string());
        assert!(
            item["output"]
                .as_str()
                .expect("text output")
                .starts_with(expected)
        );
        let path = agent.session.dir.join(format!("outputs/t000_c{i}.txt"));
        assert_eq!(std::fs::read_to_string(path)?.trim(), *expected);
    }
    Ok(elapsed)
}

#[tokio::test]
async fn cancellation_drains_active_groups_and_skips_queued_calls() -> Result<()> {
    let (_dir, mut agent) = setup(shell::Local::new(2))?;
    let calls = batch(
        &mut agent.session,
        &[
            "echo ready; sleep 30",
            "echo ready; sleep 30",
            "echo queued",
            "touch later",
        ],
        &[0, 1, 2],
    );
    let outputs = agent.session.dir.join("outputs");
    let (control, _) = Control::new();
    let monitor = agent.watch_process();
    let interrupt = async {
        for i in 0..2 {
            let path = outputs.join(format!("t000_c{i}.txt"));
            while !std::fs::read_to_string(&path).is_ok_and(|s| s.contains("ready")) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        control.cancel.cancel();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(agent.execute_tools(calls, &control, None), interrupt)
    })
    .await?;
    assert!(
        result
            .expect_err("cancelled wave")
            .to_string()
            .contains("Interrupted")
    );
    assert!(monitor.borrow().as_ref().is_some_and(|s| s.finished));
    for item in &agent.session.items()[4..6] {
        assert!(
            item["output"]
                .as_str()
                .expect("text output")
                .contains("[Interrupted; inspect worker discarded 124]")
        );
    }
    assert!(!outputs.join("t000_c2.txt").exists());
    assert!(!agent.session.meta.cwd.join("later").exists());
    Ok(())
}

struct Probe(tokio::sync::Notify);
impl Runner for Probe {
    fn max_concurrency(&self) -> usize {
        2
    }
    async fn execute(
        &self,
        args: &shell::Args,
        cwd: &Path,
        _: &Path,
        _: &Path,
        _: &CancellationToken,
    ) -> Result<(String, i32)> {
        match args.command.as_str() {
            "echo slow" => tokio::time::timeout(Duration::from_secs(5), self.0.notified())
                .await
                .expect("third read should start before the first completes"),
            "echo third" => self.0.notify_one(),
            "echo secret" => std::fs::write(cwd.join("a.txt"), "unexpected")?,
            _ => tokio::task::yield_now().await,
        }
        Ok((args.command.clone(), 0))
    }
}

#[tokio::test]
async fn help_does_not_split_reads_or_consume_prewarm_slots() -> Result<()> {
    struct Mixed {
        probe: Probe,
        demand: Vec<(String, usize)>,
    }
    impl Runner for Mixed {
        fn max_concurrency(&self) -> usize {
            2
        }
        async fn execute(
            &self,
            args: &shell::Args,
            cwd: &Path,
            session: &Path,
            path: &Path,
            cancel: &CancellationToken,
        ) -> Result<(String, i32)> {
            self.probe.execute(args, cwd, session, path, cancel).await
        }
        async fn prepare_inspections(
            &mut self,
            mode: shell::ToolMode,
            _: &Path,
            _: &Path,
            count: usize,
            _: &CancellationToken,
        ) {
            self.demand.push((mode.name().into(), count));
        }
    }
    let (_dir, mut agent) = setup(Mixed {
        probe: Probe(tokio::sync::Notify::new()),
        demand: Default::default(),
    })?;
    agent.settings.tool = "auto".parse().expect("auto");
    agent.settings.auto.enabled = ["bash", "javascript"]
        .map(|id| id.parse().expect("mode"))
        .to_vec();
    let calls = [
        ("bash", "inspect", "echo slow"),
        ("javascript", "help", " "),
        ("bash", "inspect", "echo second"),
        ("javascript", "inspect", "echo third"),
        ("bash", "help", ""),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, action, code))| {
        let arguments = json!({"action": action, "code": code});
        Call::Stored(
            json!({"name": name, "arguments": arguments.to_string(), "call_id": i.to_string()}),
        )
    })
    .collect();
    let (control, mut events) = Control::new();
    agent.execute_tools(calls, &control, None).await?;
    assert_eq!(
        agent.runner.demand,
        [("bash".to_string(), 0), ("javascript".to_string(), 1)]
    );
    let mut count = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(event, Event::ToolResult { .. }) {
            count += 1;
        }
    }
    assert_eq!(count, 5);
    for i in 0..5 {
        assert_eq!(agent.session.items()[i]["call_id"], i.to_string());
    }
    for file in ["journal.jsonl", "events.jsonl"] {
        let log = std::fs::read_to_string(agent.session.dir.join(file))?;
        assert!(log.contains("help javascript") && log.contains("help bash"));
    }
    agent.runner.demand.clear();
    let help =
        Call::Stored(json!({"name":"bash", "arguments":r#"{"action":"help"}"#, "call_id":"help"}));
    agent.execute_tools(vec![help], &control, None).await?;
    assert!(agent.runner.demand.is_empty());
    Ok(())
}

#[tokio::test]
async fn bounded_waves_keep_barriers_and_checkpoint_unexpected_changes() -> Result<()> {
    let (_dir, mut agent) = setup(Probe(tokio::sync::Notify::new()))?;
    let commands = [
        "echo slow",
        "echo secret",
        "echo third",
        "echo declared",
        "echo a",
        "make",
        "echo b",
    ];
    let calls = batch(&mut agent.session, &commands, &[0, 1, 2, 4, 6]);
    let file = agent.session.meta.cwd.join("a.txt");
    std::fs::write(&file, "original")?;
    let turn = Arc::new(
        undo::Snapshots::new(&agent.session)?
            .checkpoint("batch")
            .await?,
    );
    let mut live = Live::new(&agent.session, turn.clone()).await;
    let (control, mut events) = Control::new();
    agent
        .execute_tools(calls, &control, Some(&mut live))
        .await?;
    let mut order = Vec::new();
    let mut checkpoints = Vec::new();
    let mut observed_wave = false;
    while let Ok(e) = events.try_recv() {
        match e {
            Event::Tool { id, .. } => order.push(format!("+{id}")),
            Event::ToolResult { id, .. } => order.push(format!("-{id}")),
            Event::Line(line) if line.contains("parallel read batch") => observed_wave = true,
            Event::Checkpoints(actions) => checkpoints.push(actions),
            _ => (),
        }
    }
    assert_eq!(
        order,
        [
            "+0", "+1", "-1", "+2", "-2", "-0", "+3", "-3", "+4", "-4", "+5", "-5", "+6", "-6"
        ]
    );
    let log = std::fs::read_to_string(agent.session.dir.join("events.jsonl"))?;
    let events = log
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<serde_json::Result<Vec<_>>>()?;
    let logged: Vec<_> = events
        .iter()
        .filter(|v| v["kind"] == "tool_call")
        .filter_map(|v| v["data"]["command"].as_str())
        .collect();
    assert_eq!(logged, commands);
    for (i, command) in commands.iter().enumerate() {
        let item = &agent.session.items()[commands.len() + i];
        assert_eq!(item["call_id"], i.to_string());
        assert_eq!(item["output"], *command);
    }
    assert!(observed_wave);
    assert!(checkpoints.is_empty());
    let diff = turn.finish().await?;
    assert_eq!(diff.text.trim(), "Unknown: a.txt");
    assert!(diff.actions.is_empty());
    assert_eq!(std::fs::read_to_string(file)?, "unexpected");
    Ok(())
}

#[tokio::test]
async fn coordinated_agents_and_cli() -> Result<()> {
    use crate::peer::{self, Command};
    let (_dir, mut a) = setup(shell::Local::new(2))?;
    let home = a.settings.home.clone();
    let cwd = a.session.meta.cwd.clone();
    let id = a.session.meta.id.clone();
    let note = a.session.dir.join("outbox.md");
    std::fs::write(&note, "obsolete")?;
    a.join_workspace().await?;
    let prepare = async |a: &mut Agent| {
        a.peer
            .as_mut()
            .context("missing peer")?
            .prepare(Mode::Local)
            .await
    };
    assert!(prepare(&mut a).await?.is_empty());
    let session = Session::open(&home, &cwd, Mode::Local, "model".into(), "low".into(), None)?;
    let mut b = Agent::new(a.settings.clone(), session, String::new());
    b.join_workspace().await?;
    assert!(!prepare(&mut b).await?.contains("obsolete"));
    let mut view = b.peer_view().context("view")?;
    let query = |command| peer::run(&home, &cwd, command);
    let rows: Value = serde_json::from_str(&query(Command::List)?)?;
    assert_eq!(rows.as_array().context("list")?.len(), 2);
    let (c, _) = Control::new();
    let turn = Arc::new(
        undo::Snapshots::new(&a.session)?
            .checkpoint_for("edit", true)
            .await?,
    );
    let mut live = Live::new(&a.session, turn.clone()).await;
    let calls = batch(&mut a.session, &["echo current"], &[]);
    a.execute_tools(calls, &c, Some(&mut live)).await?;
    assert!(
        a.session.items().iter().any(|i| i["output"]
            .as_str()
            .is_some_and(|out| out.contains("current"))),
        "an idle join must not discard a pending tool request"
    );
    prepare(&mut a).await?;
    let calls = batch(
        &mut a.session,
        &[
            "printf 'Removing legacy_codec' > \"$FREEHANDS_SESSION/outbox.md\"",
            "sleep 0.5; touch finished",
        ],
        &[],
    );
    let (done, published) = tokio::join!(a.execute_tools(calls, &c, Some(&mut live)), async {
        tokio::time::timeout(
            Duration::from_secs(4),
            view.wait_for(|v| {
                v.peers
                    .iter()
                    .any(|p| p.markdown == "Removing legacy_codec")
            }),
        )
        .await??;
        ensure!(
            !cwd.join("finished").exists(),
            "outbox.md was published too late"
        );
        Ok::<_, anyhow::Error>(())
    });
    done?;
    published?;
    let context = || query(Command::Context { id: id[..8].into() });
    assert!(context()?.contains("Removing legacy_codec"));
    let public: Value = serde_json::from_str(&context()?)?;
    assert_eq!(public["outbox_md"], "Removing legacy_codec");
    assert_eq!(public["shared_md"], public["outbox_md"]);
    assert_eq!(public["edited"], json!([]));
    assert!(public["generation"].as_u64().is_some_and(|n| n > 0));
    let observed = query(Command::Diff { id: id.clone() })?;
    assert!(
        observed.contains("Observed only: finished") && !observed.contains("diff --git"),
        "{observed}"
    );
    let index = a.session.items().len();
    let args = json!({"action":"eval","code":"printf 'own text' > mine; printf 'other text' > unclaimed", "editing":["mine"]});
    a.session.push(json!({"type":"function_call", "name":"bash", "call_id":"mixed", "arguments":args.to_string()}));
    a.execute_tools(vec![Call::Local(index)], &c, Some(&mut live))
        .await?;
    let public: Value = serde_json::from_str(&context()?)?;
    assert_eq!(public["edited"], json!(["mine"]));
    let mixed = query(Command::Diff { id: id.clone() })?;
    assert!(
        mixed.contains("+own text")
            && mixed.contains("Observed only: unclaimed")
            && !mixed.contains("other text"),
        "{mixed}"
    );
    let digest = prepare(&mut b).await?;
    assert!(digest.contains("Removing legacy_codec"));
    b.peer.as_mut().context("missing peer")?.accepted();
    assert!(!prepare(&mut b).await?.contains("Removing legacy_codec"));
    a.session
        .push(crate::session::message("user", "test-only-private-text"));
    assert!(!context()?.contains("test-only-private-text"));
    a.peers("share on").await?;
    assert!(context()?.contains("test-only-private-text"));
    a.peers("share off").await?;
    assert!(!context()?.contains("test-only-private-text"));
    std::fs::remove_file(&note)?;
    a.edits(&c).await?;
    tokio::time::timeout(
        Duration::from_secs(4),
        view.wait_for(|v| v.peers.iter().any(|p| p.markdown.is_empty())),
    )
    .await??;
    assert!(prepare(&mut b).await?.contains("withdrawn"));
    let changes = turn.finish().await?;
    assert_eq!(changes.actions.len(), 1);
    assert!(changes.actions.contains_key("A mine"));
    assert!(!changes.text.contains("other text"));
    Ok(())
}

#[tokio::test]
async fn unreserved_reads_neither_block_writers_nor_refresh_stale_edits() -> Result<()> {
    let (_dir, mut a) = setup(shell::Local::new(2))?;
    a.settings.peer_wait = Duration::from_secs(1);
    a.join_workspace().await?;
    let cwd = a.session.meta.cwd.clone();
    let s = Session::open(
        &a.settings.home,
        &cwd,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    let mut b = Agent::new(a.settings.clone(), s, String::new());
    b.join_workspace().await?;
    let (control, _) = Control::new();
    let reader = a.peer.as_mut().context("reader")?;
    let writer = b.peer.as_mut().context("writer")?;
    reader.prepare(Mode::Local).await?;
    writer.prepare(Mode::Local).await?;
    let file = ["a.txt".to_owned()];

    // A poll may be waiting for precisely the write B is about to make.
    let poll = reader.claim(&[], &control).await?;
    let edit = writer.claim(&file, &control).await?;
    reader.complete(poll, None).await?;
    // A second read must not wait on the active writer either.
    let read = reader.claim(&[], &control).await?;
    reader.complete(read, None).await?;
    std::fs::write(cwd.join("a.txt"), "new contents")?;
    writer
        .complete(edit, Some(undo::Observation::restored(file.to_vec())))
        .await?;

    // Both calls use A's original observation. Reading the new contents
    // doesn't authorize an already-generated edit in the same response.
    let calls = batch(&mut a.session, &["cat a.txt", "echo declared"], &[0]);
    a.execute_tools(calls, &control, None).await?;
    let events = std::fs::read_to_string(a.session.dir.join("events.jsonl"))?;
    let log: Vec<_> = events
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<serde_json::Result<Vec<_>>>()?
        .into_iter()
        .filter(|v| v["kind"] == "peer_admission")
        .collect();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0]["data"]["started"], 1);
    assert_eq!(log[0]["data"]["outcome"], "admitted");
    assert_eq!(log[1]["data"]["reason"], "overlapping_change");
    assert_eq!(log[1]["data"]["started"], 0);
    let conflict = a
        .session
        .items()
        .iter()
        .rev()
        .find_map(|i| i["output"].as_str())
        .context("missing rejection")?;
    assert!(conflict.starts_with("[conflict] Peer changes invalidated"));
    assert!(conflict.contains("did not run") && conflict.contains("current contents"));
    assert!(!conflict.contains("Read the affected files again"));
    assert!(a.session.items().iter().any(|i| {
        i["output"]
            .as_str()
            .is_some_and(|s| s.contains("new contents"))
    }));
    // A read with no snapshot isn't a workspace-wide change by A.
    let edit = writer.claim(&file, &control).await?;
    // Unlike an unreserved read, an unverified writer invalidates even b.txt.
    writer.complete(edit, None).await?;
    let reader = a.peer.as_mut().context("reader")?;
    let rejection = reader
        .claim(&["b.txt".into()], &control)
        .await
        .err()
        .context("expected workspace invalidation")?;
    assert_eq!(
        rejection.downcast_ref::<crate::peer::Rejection>(),
        Some(&crate::peer::Rejection::OverlappingChange)
    );
    Ok(())
}

#[tokio::test]
async fn rejected_write_shows_only_the_declared_overlap() -> Result<()> {
    let (_dir, mut a) = setup(shell::Local::new(1))?;
    let cwd = a.session.meta.cwd.clone();
    let path = cwd.join("a.txt");
    let unrelated = cwd.join("private.txt");
    std::fs::write(&path, "original\n")?;
    std::fs::write(&unrelated, "not public\n")?;
    a.join_workspace().await?;
    let session = Session::open(
        &a.settings.home,
        &cwd,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    let mut b = Agent::new(a.settings.clone(), session, String::new());
    b.join_workspace().await?;
    let (control, _) = Control::new();
    let turn = undo::Snapshots::new(&a.session)?
        .checkpoint_for("test", true)
        .await?;
    let mut live = Live::new(&a.session, Arc::new(turn)).await;
    a.peer
        .as_mut()
        .context("reader")?
        .prepare(Mode::Local)
        .await?;
    let calls = batch(&mut a.session, &["cat a.txt"], &[0]);
    a.execute_tools(calls, &control, Some(&mut live)).await?;
    a.peer
        .as_mut()
        .context("reader")?
        .prepare(Mode::Local)
        .await?;
    let writer = b.peer.as_mut().context("writer")?;
    writer.prepare(Mode::Local).await?;
    let files = vec!["a.txt".into(), "private.txt".into()];
    let guard = writer.claim(&files, &control).await?;
    std::fs::write(&path, "replacement\n")?;
    std::fs::write(&unrelated, "confidential\n")?;
    writer
        .complete(guard, Some(undo::Observation::restored(files)))
        .await?;
    assert!(live.overlap(&[".".into()]).await.is_none());
    let calls = batch(&mut a.session, &["echo declared"], &[]);
    a.execute_tools(calls, &control, Some(&mut live)).await?;
    let result = a
        .session
        .items()
        .iter()
        .rev()
        .find_map(|i| i["output"].as_str())
        .context("missing conflict")?;
    assert!(
        result.starts_with("[conflict] Peer changes invalidated"),
        "{result}"
    );
    assert!(
        result.contains("-original") && result.contains("+replacement"),
        "{result}"
    );
    assert!(!result.contains("private.txt") && !result.contains("confidential"));
    assert!(!result.contains("echo declared"));

    // Do not send new files, or partial hunks for large changes.
    std::fs::write(cwd.join("new.txt"), "new file\n")?;
    assert!(live.overlap(&["new.txt".into()]).await.is_none());
    std::fs::write(&path, "z".repeat(4097))?;
    assert!(live.overlap(&["a.txt".into()]).await.is_none());
    Ok(())
}

#[tokio::test]
async fn overlapping_turns_restore_only_owned_versions() -> Result<()> {
    let (_dir, mut a) = setup(shell::Local::new(2))?;
    let root = &a.session.meta.cwd.clone();
    let mut b = Session::open(
        &a.settings.home,
        root,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    a.session.save().await?;
    b.save().await?;
    let start = async |s: &Session| undo::Snapshots::new(s)?.checkpoint_for("test", true).await;
    let ta = start(&a.session).await?;
    let tb = start(&b).await?;
    let a0 = ta.boundary().await?;
    let b0 = tb.boundary().await?;
    std::fs::write(root.join("a.txt"), "only A")?;
    ta.verified(&a0, true, Some(&["a.txt".into()])).await?;
    std::fs::write(root.join("b.txt"), "only B")?;
    let declared = ["b.txt".to_string()];
    let preview = tb.live_patch(&b0, Some(&declared)).await?;
    assert!(preview.contains("only B") && !preview.contains("only A"));
    let (inline, change) = tb.verified(&b0, true, Some(&declared)).await?;
    assert_eq!(change.observed.len(), 2);
    assert_eq!(change.edited, ["b.txt"]);
    assert!(inline.text.contains("only B") && !inline.text.contains("only A"));
    std::fs::write(root.join("external.txt"), "editor")?;
    ta.finish().await?;
    let diff = tb.finish().await?;
    assert!(
        diff.text.contains("Peer ")
            && diff.text.contains(" edited a.txt")
            && !diff.text.contains("only A"),
        "{}",
        diff.text
    );
    assert!(diff.text.contains("External: external.txt"));
    let b_repo = undo::Snapshots::new(&b)?;
    let plan = b_repo.preview(None).await?;
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].path, "b.txt");
    let action = diff.actions.get("A b.txt").context("B restore")?;
    let ta = start(&a.session).await?;
    let before = ta.boundary().await?;
    std::fs::write(root.join("b.txt"), "now A")?;
    ta.verified(&before, true, Some(&["b.txt".into()])).await?;
    ta.finish().await?;
    assert!(
        action
            .apply(&b)
            .await
            .err()
            .context("allowed stale action")?
            .to_string()
            .contains("Peer")
    );
    assert!(b_repo.preview(None).await.is_err());
    assert_eq!(std::fs::read_to_string(root.join("b.txt"))?, "now A");
    Ok(())
}

#[tokio::test]
async fn peer_retirement_deltas_and_late_join() -> Result<()> {
    let (_dir, mut a) = setup(shell::Local::new(1))?;
    a.join_workspace().await?;
    let join = async |a: &Agent| -> Result<Agent> {
        let session = Session::open(
            &a.settings.home,
            &a.session.meta.cwd,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let mut agent = Agent::new(a.settings.clone(), session, String::new());
        agent.join_workspace().await?;
        Ok(agent)
    };
    let mut view = a.peer_view().context("view")?;
    let mut b = join(&a).await?;
    let (control, _) = Control::new();
    let note = b.session.dir.join("outbox.md");
    for msg in ["legacy plan", "use codec_core instead"] {
        std::fs::write(&note, msg)?;
        b.edits(&control).await?;
    }
    let mut c = join(&a).await?;
    let mut cv = c.peer_view().context("view")?;
    tokio::time::timeout(
        Duration::from_secs(4),
        cv.wait_for(|v| {
            v.peers
                .iter()
                .any(|p| p.markdown == "use codec_core instead" && p.generation == 0)
        }),
    )
    .await??;
    let cp = c.peer.as_mut().context("C")?;
    let tail = cp.prepare(Mode::Api).await?;
    assert!(tail.contains("codec_core") && !tail.contains("legacy plan"));
    cp.accepted();
    assert!(cp.prepare(Mode::Api).await?.is_empty());
    drop(c);
    tokio::time::timeout(
        Duration::from_secs(4),
        view.wait_for(|v| v.peers.len() == 1),
    )
    .await??;
    let ap = a.peer.as_mut().context("A")?;
    ap.prepare(Mode::Local).await?;
    ap.accepted();
    drop(b);
    tokio::time::timeout(
        Duration::from_secs(4),
        view.wait_for(|v| v.peers.is_empty()),
    )
    .await??;
    assert!(ap.prepare(Mode::Local).await?.is_empty());
    ap.accepted();
    let mut b = join(&a).await?;
    let bp = b.peer.as_mut().context("B")?;
    bp.prepare(Mode::Local).await?;
    let paths = vec!["changed".to_owned()];
    let guard = bp.claim(&paths, &control).await?;
    std::fs::write(a.session.meta.cwd.join("changed"), "new")?;
    bp.complete(guard, Some(undo::Observation::restored(paths)))
        .await?;
    tokio::time::timeout(
        Duration::from_secs(4),
        view.wait_for(|v| v.peers.iter().any(|p| p.generation > 0)),
    )
    .await??;
    drop(b);
    tokio::time::timeout(
        Duration::from_secs(4),
        view.wait_for(|v| v.peers.is_empty()),
    )
    .await??;
    let ap = a.peer.as_mut().context("A")?;
    assert!(ap.prepare(Mode::Local).await?.contains("exited"));
    ap.accepted();
    assert!(ap.prepare(Mode::Local).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn waiting_line_names_owner_overlapping_path_and_action() -> Result<()> {
    let (_dir, mut a) = setup(shell::Local::new(1))?;
    a.join_workspace().await?;
    let s = Session::open(
        &a.settings.home,
        &a.session.meta.cwd,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    let mut b = Agent::new(a.settings.clone(), s, String::new());
    b.join_workspace().await?;
    let mut view = b.peer_view().context("view")?;
    let owner = a.peer.as_mut().context("owner")?;
    let waiter = b.peer.as_mut().context("waiter")?;
    owner.prepare(Mode::Local).await?;
    waiter.prepare(Mode::Local).await?;
    let (control, mut events) = Control::new();
    owner.phase(&a.session, "migrating consumers", None).await?;
    let guard = owner
        .claim(&["other".into(), "src/codec".into()], &control)
        .await?;
    let deadline = Duration::from_secs(4);
    tokio::time::timeout(
        deadline,
        view.wait_for(|v| v.peers.iter().any(|p| p.phase == "migrating consumers")),
    )
    .await??;
    let paths = ["src/codec/json.rs".into()];
    let (claim, release) = tokio::join!(waiter.claim(&paths, &control), async {
        let Some(Event::Line(line)) = tokio::time::timeout(deadline, events.recv()).await? else {
            anyhow::bail!("expected wait line");
        };
        ensure!(
            line.contains(&a.session.meta.id[..8])
                && line.contains("src/codec")
                && line.contains("migrating consumers")
                && !line.contains("other"),
            "{line}"
        );
        guard.complete(None).await
    });
    release?;
    claim?.complete(None).await?;
    assert!(events.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn invalid_edit_path_is_not_a_peer_conflict() -> Result<()> {
    let (_dir, mut agent) = setup(shell::Local::new(1))?;
    agent.join_workspace().await?;
    agent
        .peer
        .as_mut()
        .context("missing peer")?
        .prepare(Mode::Local)
        .await?;
    let args = json!({"action":"eval","code":"touch marker", "editing":["../sibling/file"]});
    let index = agent.session.items().len();
    agent.session.push(json!({"type":"function_call", "name":"bash", "call_id":"bad-path", "arguments":args.to_string()}));
    agent
        .execute_tools(vec![Call::Local(index)], &Control::new().0, None)
        .await?;
    assert!(
        !agent.session.meta.cwd.join("marker").exists(),
        "invalid edit ran"
    );
    let message = agent.session.items()[index + 1]["output"]
        .as_str()
        .context("tool output")?;
    assert!(
        message.contains("../sibling/file") && !message.contains("[conflict]"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn solo_command_never_claims_a_concurrent_external_deletion() -> Result<()> {
    struct Build(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
    impl Runner for Build {
        async fn execute(
            &self,
            _: &shell::Args,
            _: &Path,
            _: &Path,
            _: &Path,
            _: &CancellationToken,
        ) -> Result<(String, i32)> {
            self.0.notify_one();
            self.1.notified().await;
            Ok(("built".into(), 0))
        }
    }
    for advertise in [true, false] {
        let (_dir, mut agent) = setup(Build(Default::default(), Default::default()))?;
        agent.settings.advertise_editing = advertise;
        let file = agent.session.meta.cwd.join("foo.md");
        std::fs::write(&file, "not ours")?;
        let repo = undo::Snapshots::new(&agent.session)?;
        let turn = Arc::new(repo.clone().checkpoint_for("build", true).await?);
        let mut live = Live::new(&agent.session, turn.clone()).await;
        let calls = batch(&mut agent.session, &["cargo build --release"], &[]);
        let (c, mut events) = Control::new();
        let (started, resume) = (agent.runner.0.clone(), agent.runner.1.clone());
        let external = async {
            started.notified().await;
            std::fs::remove_file(&file)?;
            resume.notify_one();
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::try_join!(agent.execute_tools(calls, &c, Some(&mut live)), external)
        })
        .await??;
        let diff = turn.finish().await?;
        assert_eq!(diff.text.trim(), "Unknown: foo.md");
        assert!(diff.actions.is_empty());
        while let Ok(e) = events.try_recv() {
            assert!(!matches!(e, Event::Checkpoints(_) | Event::Workspace(_)));
        }
        assert!(!file.exists());
    }
    Ok(())
}

#[tokio::test]
async fn auto_routes_mixed_calls_and_keeps_independent_live_notebooks() -> Result<()> {
    let (dir, mut agent) = setup(shell::Local::new(2))?;
    let mode = |s: &str| s.parse::<shell::ToolMode>().expect("mode");
    let cfg = dir.path().join("config.json");
    std::fs::write(&cfg, r#"{"auto_providers":[]}"#)?;
    assert!(agent.prepare_code_mode(mode("auto")).await.is_err());
    std::fs::write(
        &cfg,
        r#"{"auto_providers":["javascript","starlark","bash","javascript","missing"]}"#,
    )?;
    let selection = agent.prepare_code_mode(mode("auto")).await?;
    agent.switch_code_mode(selection, 2, String::new()).await?;
    assert_eq!(
        agent.settings.providers(),
        &[mode("javascript"), mode("starlark"), mode("bash")]
    );
    assert_eq!(agent.session.meta.code_mode, Some(mode("auto")));
    assert!(agent.select_notebook(mode("sql")).is_err());
    let views = agent.auto_views();
    assert_eq!(
        views
            .iter()
            .map(shell::NotebookView::mode)
            .collect::<Vec<_>>(),
        agent.settings.providers()
    );
    assert!(views.iter().all(|view| !view.shared_snapshot().live));
    let js = agent.notebook_view();
    assert!(js.same_runtime(&views[0]));
    let (control, mut events) = Control::new();
    let calls = [
        ("bash", "inspect", "echo shell"),
        ("javascript", "inspect", "21 + 21"),
        ("javascript", "eval", "const shared = 20"),
        ("starlark", "eval", "shared = 70"),
        ("sql", "eval", "SELECT 1"),
        ("bash", "pop", ""),
        ("javascript", "help", ""),
        ("starlark", "eval", "fail(\"isolated\")"),
        ("javascript", "eval", "shared + 3"),
    ].into_iter().enumerate().map(|(i,(name, action, code))| {
        Call::Stored(json!({"name":name,"arguments":json!({"action":action,"code":code}).to_string(), "call_id":i.to_string()}))
    }).collect();
    agent.execute_tools(calls, &control, None).await?;
    let mut started = vec![];
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Tool { tool, .. } => started.push(tool),
            Event::ToolResult { .. } => break,
            _ => (),
        }
    }
    assert_eq!(started, [mode("bash"), mode("javascript")]);
    let log = std::fs::read_to_string(agent.session.dir.join("events.jsonl"))?;
    let events = log
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<serde_json::Result<Vec<_>>>()?;
    let routes: Vec<_> = events
        .iter()
        .filter(|v| v["kind"] == "tool_call")
        .map(|v| {
            let data = &v["data"];
            (
                data["provider"]
                    .as_str()
                    .expect("tool_call provider must be a string"),
                data["action"]
                    .as_str()
                    .expect("tool_call action must be a string"),
            )
        })
        .collect();
    assert_eq!(
        routes,
        [
            ("bash", "inspect"),
            ("javascript", "inspect"),
            ("javascript", "eval"),
            ("starlark", "eval"),
            ("javascript", "help"),
            ("starlark", "eval"),
            ("javascript", "eval"),
        ]
    );
    for (i, expected) in [
        "shell",
        "42",
        "[new notebook 0]",
        "[new notebook 0]",
        "Unknown tool",
        "Unsupported notebook action",
        "JavaScript notebook",
        "isolated",
        "23",
    ]
    .iter()
    .enumerate()
    {
        let result = &agent.session.items()[i];
        assert_eq!(result["call_id"], i.to_string());
        assert!(
            result["output"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{result}"
        );
    }
    agent.runner.finish_turn().await?;
    assert_eq!(js.snapshot().depth, 2);
    agent.select_notebook(mode("starlark"))?;
    let star = agent.notebook_view();
    assert_eq!(star.snapshot().depth, 1);
    assert_eq!(
        agent
            .user_cell("shared + 3", CancellationToken::new())
            .await?,
        0
    );
    assert!(
        star.snapshot()
            .cells
            .last()
            .context("starlark cell")?
            .output
            .contains("73")
    );
    assert_eq!(js.snapshot().depth, 2);
    agent.select_view(&views[2])?;
    assert_eq!(
        agent
            .user_cell("echo from_user", CancellationToken::new())
            .await?,
        0
    );
    let command = views[2].shared_snapshot();
    assert!(!command.live && command.bindings.is_empty() && command.depth == 0);
    assert!(command.cells[0].user && command.cells[0].output.contains("from_user"));
    assert!(agent.pop_cell(CancellationToken::new()).await.is_err());
    assert_eq!(agent.session.meta.code_mode, Some(mode("auto")));
    assert_eq!(agent.settings.providers().len(), 3);
    assert_eq!(js.shared_snapshot().depth, 2);
    // A failed refresh cannot take down the live interpreters. A successful
    // refresh only retires removed slots, even if the selected tab disappears.
    std::fs::write(&cfg, r#"{"auto_providers":["javascript","missing"]}"#)?;
    assert!(agent.prepare_code_mode(mode("auto")).await.is_err());
    assert!(js.snapshot().live && star.snapshot().live);
    agent.select_view(&star)?;
    std::fs::write(&cfg, r#"{"auto_providers":["bash","javascript","sql"]}"#)?;
    let refresh = agent.prepare_code_mode(mode("auto")).await?;
    agent.switch_code_mode(refresh, 2, String::new()).await?;
    assert_eq!(
        agent.settings.providers(),
        &[mode("bash"), mode("javascript"), mode("sql")]
    );
    assert!(agent.notebook_view().same_runtime(&js));
    assert!(agent.auto_views()[0].same_runtime(&views[2]));
    assert!(!star.snapshot().live && agent.select_view(&star).is_err());
    assert_eq!(
        agent
            .user_cell("shared + 9", CancellationToken::new())
            .await?,
        0
    );
    assert!(
        js.snapshot()
            .cells
            .last()
            .context("JS result")?
            .output
            .contains("29")
    );
    let single = agent.prepare_code_mode(mode("bash")).await?;
    agent.switch_code_mode(single, 2, String::new()).await?;
    assert!(!js.snapshot().live && !star.snapshot().live);
    assert!(agent.select_view(&views[2]).is_err());
    assert_eq!(agent.settings.providers(), &[mode("bash")]);
    Ok(())
}

#[tokio::test]
async fn notebook_width_keeps_full_description_in_live_events_and_journal() -> Result<()> {
    let (_dir, mut agent) = setup(Probe(tokio::sync::Notify::new()))?;
    let title = format!("Review {}through the last file", "source files ".repeat(12));
    let args = json!({"action":"eval", "code":"echo ok", "description":title});
    let index = agent.session.items().len();
    agent.session.push(json!({"type":"function_call", "name":"bash", "call_id":"wide", "arguments":args.to_string()}));
    let (control, mut events) = Control::new();
    agent
        .execute_tools(vec![Call::Local(index)], &control, None)
        .await?;
    let mut live = None;
    let mut completed = None;
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Tool { title, .. } => live = Some(title),
            Event::ToolResult { summary, .. } => completed = Some(summary),
            _ => {}
        }
    }
    assert_eq!(live.as_deref(), Some(title.as_str()));
    let summary = completed.expect("tool result");
    assert!(summary.starts_with(&format!("{title} · exit 0 · ")));
    let log = std::fs::read_to_string(agent.session.dir.join("journal.jsonl"))?;
    assert!(log.contains(&summary));
    Ok(())
}

#[test]
fn notebook_width_keeps_verbatim_commands_out_of_tab_activity() {
    let command = format!("echo\t{}", "private ".repeat(30));
    let description = command.replace('\t', " ");
    let fallback: String = journal::tool_title(&command).collect();
    assert_eq!(journal::cell_title("", &command), fallback);
    assert_eq!(journal::cell_title(&description, &command), fallback);
}
