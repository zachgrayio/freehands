//! SELF memory only. Server-managed compaction is exercised in stored.rs.
use super::*;
use freehands::agent::Event;
use freehands::session::message;
use std::fs;

async fn seeded() -> (tempfile::TempDir, TcpListener, Agent) {
    let (temp, listener, mut agent) = setup(Mode::Local).await;
    agent.session.meta.compaction.keep_recent_tokens = 1;
    agent.session.begin("pinned workspace");
    agent
        .session
        .push(message("user", "old history ".repeat(500)));
    agent.session.push(message("assistant", "completed"));
    (temp, listener, agent)
}
async fn connect(l: &TcpListener) -> Socket {
    accept_async(l.accept().await.expect("failed to accept TCP connection").0)
        .await
        .expect("failed to complete websocket handshake")
}
#[tokio::test]
async fn fallback_isolated_accounted_archived_and_resumable() {
    let (temp, l, mut a) = seeded().await;
    a.settings.context_window = Some(17000);
    let (c, mut events) = Control::new();
    c.enqueue("not for the summary".into());
    let server = tokio::spawn(async move {
        let mut ws = connect(&l).await;
        let summary = recv(&mut ws).await;
        assert_eq!(summary["store"], false);
        assert_eq!(summary["tools"], json!([]));
        assert_eq!(summary["model"], "model");
        assert!(summary.get("context_management").is_none());
        assert!(
            (256..16384).contains(
                &summary["max_output_tokens"]
                    .as_u64()
                    .expect("max_output_tokens should be a u64")
            )
        );
        assert!(summary["previous_response_id"].is_null());
        assert!(summary.to_string().contains("old history"));
        assert!(!summary.to_string().contains("current request"));
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"summary"}}),
        )
        .await;
        send(
            &mut ws,
            json!({"type":"response.output_text.delta","delta":"hidden"}),
        )
        .await;
        assert!(timeout(Duration::from_millis(60), ws.next()).await.is_err());
        send(&mut ws, done("summary", say("handoff"))).await;
        let request = recv(&mut ws).await;
        assert_eq!(
            self_history(&request)[0],
            message("developer", "pinned workspace")
        );
        assert!(self_history(&request)[1].to_string().contains("handoff"));
        assert_eq!(
            self_history(&request)[2],
            message("user", "current request")
        );
        assert!(!request.to_string().contains("old history"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    a.turn("current request", &c)
        .await
        .expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(c.queued(), ["not for the summary"]);
    while let Ok(e) = events.try_recv() {
        assert!(!matches!(e, Event::Text(_)));
    }
    assert_eq!(a.session.meta.input, 16);
    assert_eq!(a.session.meta.context, 8);
    let dir = &a.session.dir;
    let log = fs::read_to_string(dir.join("events.jsonl")).expect("failed to read events.jsonl");
    assert!(log.contains("compaction_usage") && log.contains("fallback"));
    let archive = fs::read_dir(dir.join("outputs"))
        .expect("failed to read outputs dir")
        .next()
        .expect("outputs dir should contain an archive")
        .expect("failed to read archive dir entry")
        .path();
    let raw = fs::read_to_string(archive).expect("failed to read archive file");
    assert!(raw.contains("current request") && raw.contains("old history"));
    let journal =
        fs::read_to_string(dir.join("journal.jsonl")).expect("failed to read journal.jsonl");
    assert!(journal.contains("current request") && !journal.contains("handoff"));
    drop(a);
    let s = Session::open(
        &temp.path().join("home"),
        temp.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )
    .expect("failed to reopen session");
    assert_eq!(s.meta.compaction.keep_recent_tokens, 1);
    assert!(s.input().to_string().contains("handoff"));
}
#[tokio::test]
async fn rejected_summary_shrinks_without_replaying_the_turn() {
    let (_temp, listener, mut agent) = seeded().await;
    agent.settings.context_window = Some(17000);
    let server = tokio::spawn(async move {
        let mut ws = connect(&listener).await;
        let first = recv(&mut ws).await;
        assert_eq!(first["tools"], json!([]));
        send(&mut ws, json!({"type":"response.failed","response":{"error":{"code":"context_length_exceeded"}}})).await;
        let mut ws = connect(&listener).await;
        let shorter = recv(&mut ws).await;
        assert_eq!(shorter["tools"], json!([]));
        assert!(shorter.to_string().len() < first.to_string().len());
        assert!(shorter.to_string().contains("Middle omitted"));
        send(&mut ws, done("summary", say("handoff"))).await;
        assert!(recv(&mut ws).await.to_string().contains("handoff"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    timeout(
        Duration::from_secs(10),
        agent.turn("current request", &Control::new().0),
    )
    .await
    .expect("summary timed out")
    .expect("summary retry failed");
    server.await.expect("mock server task panicked");
}

#[tokio::test]
async fn overflow_after_tool_retries_only_request() {
    for incremental in [true, false] {
        for id in [None, Some("resp_rejected")] {
            overflow_after_tool(id, incremental).await;
        }
    }
}

async fn overflow_after_tool(id: Option<&'static str>, incremental: bool) {
    let (temp, l, mut a) = seeded().await;
    a.settings.self_continuation = incremental;
    let server = tokio::spawn(async move {
        let mut ws = connect(&l).await;
        recv(&mut ws).await;
        send(&mut ws, done("tool", tool())).await;
        let next = recv(&mut ws).await;
        assert_eq!(
            next["previous_response_id"].as_str(),
            incremental.then_some("tool")
        );
        assert!(next.to_string().contains("function_call_output"));
        let mut failure = json!({"type":"response.failed","response":{
            "error":{"code":"context_length_exceeded","message":"too large"}
        }});
        if let Some(id) = id {
            failure["response"]["id"] = json!(id);
        }
        send(&mut ws, failure).await;
        let mut ws = connect(&l).await;
        for id in ["summary", "task"] {
            assert_eq!(recv(&mut ws).await["tools"], json!([]));
            send(&mut ws, done(id, say("notes"))).await;
        }
        let retry = recv(&mut ws).await;
        assert!(retry.get("previous_response_id").is_none());
        assert!(retry.to_string().contains("function_call_output"));
        assert!(!retry.to_string().contains("old history"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    timeout(
        Duration::from_secs(10),
        a.turn("current request", &Control::new().0),
    )
    .await
    .expect("turn timed out")
    .expect("turn should succeed after compaction retry");
    server.await.expect("mock server task panicked");
    assert_eq!(
        fs::read_to_string(temp.path().join("marker"))
            .expect("failed to read marker file")
            .lines()
            .count(),
        1
    );
}
#[tokio::test]
async fn second_overflow_surfaces_instead_of_rolling_back() {
    let (_temp, l, mut a) = seeded().await;
    let server = tokio::spawn(async move {
        let mut ws = connect(&l).await;
        let error = json!({"type":"error","status":400,"code":"context_length_exceeded"});
        recv(&mut ws).await;
        send(&mut ws, error.clone()).await;
        let mut ws = connect(&l).await;
        recv(&mut ws).await;
        send(&mut ws, done("summary", say("notes"))).await;
        recv(&mut ws).await;
        send(&mut ws, error).await;
    });
    let err = timeout(Duration::from_secs(5), a.turn("latest", &Control::new().0))
        .await
        .expect("turn timed out")
        .expect_err("second overflow should fail");
    assert!(err.to_string().contains("context_length_exceeded"));
    server.await.expect("mock server task panicked");
    assert!(a.session.input().to_string().contains("notes"));
}
#[tokio::test]
async fn external_edits_win_over_slow_summary() {
    let (_temp, l, mut a) = seeded().await;
    a.settings.context_window = Some(17000);
    let path = a.session.dir.join("transcript.json");
    let server = tokio::spawn(async move {
        let mut ws = connect(&l).await;
        recv(&mut ws).await;
        fs::write(
            path,
            json!({"items":[message("user","external edit")]}).to_string(),
        )
        .expect("failed to write external transcript edit");
        send(&mut ws, done("summary", say("stale"))).await;
        let request = recv(&mut ws).await.to_string();
        assert!(request.contains("external edit") && !request.contains("stale"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    a.turn("latest", &Control::new().0)
        .await
        .expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(
        fs::read_dir(a.session.dir.join("outputs"))
            .expect("failed to read outputs dir")
            .count(),
        0
    );
}
#[tokio::test]
async fn cancel_during_summary_preserves_history() {
    let (_temp, l, mut a) = seeded().await;
    a.settings.context_window = Some(17000);
    let (c, _) = Control::new();
    let cancel = c.cancel.clone();
    let server = tokio::spawn(async move {
        let mut ws = connect(&l).await;
        assert_eq!(recv(&mut ws).await["tools"], json!([]));
        cancel.cancel();
        let _ = ws.next().await;
    });
    assert!(a.turn("latest", &c).await.is_err());
    server.await.expect("mock server task panicked");
    assert!(a.session.input().to_string().contains("old history"));
}
#[tokio::test]
async fn failed_summary_keeps_original_and_billed_usage() {
    let (_temp, l, mut a) = seeded().await;
    a.session.meta.compaction.enabled = true;
    a.session.meta.compaction.threshold_tokens = std::num::NonZeroU64::new(20);
    let server = tokio::spawn(async move {
        let mut ws = connect(&l).await;
        recv(&mut ws).await;
        send(&mut ws, done("summary", say(""))).await;
        assert!(recv(&mut ws).await.to_string().contains("old history"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    a.turn("latest", &Control::new().0)
        .await
        .expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(a.session.meta.input, 16);
    assert!(
        fs::read_to_string(a.session.dir.join("events.jsonl"))
            .expect("failed to read events.jsonl")
            .contains("compaction_failed")
    );
}

#[tokio::test]
async fn overflow_with_generation_evidence_never_replays() {
    for evidence in ["delta", "output", "usage"] {
        let (_temp, listener, mut agent) = seeded().await;
        let server = async {
            let mut ws = connect(&listener).await;
            recv(&mut ws).await;
            let mut response = json!({"id":"started", "status":"failed",
                "error":{"code":"context_length_exceeded"}});
            if evidence == "delta" {
                send(&mut ws, json!({"type":"response.output_text.delta","response_id":"started","delta":"partial"})).await;
            } else if evidence == "output" {
                response["output"] = say("partial");
            } else {
                response
                    .as_object_mut()
                    .expect("response should be a JSON object")
                    .remove("id");
                response["usage"] = json!({"output_tokens":1});
            }
            send(
                &mut ws,
                json!({"type":"response.failed","response":response}),
            )
            .await;
        };
        let client = async {
            let error = agent
                .turn("ask", &Control::new().0)
                .await
                .expect_err("overflow after generation evidence should fail");
            assert!(error.to_string().contains("context_length_exceeded"));
            let events = fs::read_to_string(agent.session.dir.join("events.jsonl"))
                .expect("failed to read events.jsonl");
            assert!(!events.contains("compaction_start"));
        };
        timeout(Duration::from_secs(6), async {
            tokio::join!(server, client)
        })
        .await
        .expect("overflow test timed out");
    }
}

#[tokio::test]
async fn resumed_self_does_not_compact_opaque_reasoning_at_57_percent() {
    let (temp, listener, mut agent) = seeded().await;
    agent.settings.context_window = Some(272_000);
    agent.session.meta.context = 156_201;
    agent.session.push(message("user", "a".repeat(600_000)));
    agent
        .session
        .push(json!({"type":"reasoning", "encrypted_content":"x".repeat(359_376)}));
    agent.session.push(message("assistant", "done"));
    agent.session.push(
        json!({"role":"user","content":[{"type":"input_image","image_url":"x".repeat(120_000)}]}),
    );
    agent.session.save().await.expect("failed to save session");
    let settings = agent.settings.clone();
    drop(agent);
    let session = Session::open(
        &temp.path().join("home"),
        temp.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )
    .expect("failed to reopen session");
    assert_eq!(session.meta.context, 156_201);
    let mut agent = Agent::new(settings, session, String::new());
    let server = tokio::spawn(async move {
        let mut ws = connect(&listener).await;
        let request = recv(&mut ws).await;
        assert!(request.get("context_management").is_none());
        assert_eq!(request["tools"][0]["name"], "bash");
        assert_eq!(
            self_history(&request)[4]["encrypted_content"]
                .as_str()
                .expect("encrypted_content should be a string")
                .len(),
            359_376
        );
        assert_eq!(
            self_history(&request)[6]["content"][0]["image_url"]
                .as_str()
                .expect("image_url should be a string")
                .len(),
            120_000
        );
        send(&mut ws, done("normal", say("ok"))).await;
    });
    agent
        .turn("next", &Control::new().0)
        .await
        .expect("turn should succeed");
    server.await.expect("mock server task panicked");
    let dir = &agent.session.dir;
    assert!(
        !fs::read_to_string(dir.join("events.jsonl"))
            .expect("failed to read events.jsonl")
            .contains("compaction_start")
    );
    assert!(
        fs::read_to_string(dir.join("session.json"))
            .expect("failed to read session.json")
            .contains("compaction_usage")
    );
}

#[tokio::test]
async fn enabled_self_uses_measured_input_after_restart_then_resets_on_summary() {
    let (temp, listener, mut agent) = seeded().await;
    agent.session.meta.compaction.enabled = true;
    agent.session.meta.compaction.threshold_tokens = std::num::NonZeroU64::new(10_000);
    let server = tokio::spawn(async move {
        let mut ws = connect(&listener).await;
        let first = recv(&mut ws).await;
        assert_eq!(first["tools"][0]["name"], "bash");
        let mut response = done("one", say("done"));
        response["response"]["usage"]["input_tokens"] = json!(10_000);
        send(&mut ws, response).await;
        let mut ws = connect(&listener).await;
        let summary = recv(&mut ws).await;
        assert_eq!(summary["tools"], json!([]));
        assert_eq!(summary["max_output_tokens"], 16384);
        assert!(
            summary["input"][0]["content"][0]["text"]
                .as_str()
                .expect("summary prompt text should be a string")
                .contains("## Goal")
        );
        send(&mut ws, done("summary", say("summary notes"))).await;
        let next = recv(&mut ws).await;
        assert!(
            self_history(&next)[1]["content"][0]["text"]
                .as_str()
                .expect("handoff text should be a string")
                .ends_with("<summary>\nsummary notes\n</summary>")
        );
        assert!(next.get("max_output_tokens").is_none());
        let mut response = done("two", say("ok"));
        response["response"]
            .as_object_mut()
            .expect("response payload should be a JSON object")
            .remove("usage");
        send(&mut ws, response).await;
    });
    agent
        .turn("first", &Control::new().0)
        .await
        .expect("first turn should succeed");
    let settings = agent.settings.clone();
    drop(agent);
    let session = Session::open(
        &temp.path().join("home"),
        temp.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )
    .expect("failed to reopen session");
    let mut agent = Agent::new(settings, session, String::new());
    agent
        .turn("second", &Control::new().0)
        .await
        .expect("second turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(agent.session.meta.context, 10_000);
    assert!(
        !fs::read_to_string(agent.session.dir.join("session.json"))
            .expect("failed to read session.json")
            .contains("compaction_usage")
    );
}

#[tokio::test]
async fn unknown_self_window_does_not_use_display_default_as_a_limit() {
    let (_temp, listener, mut agent) = seeded().await;
    assert_eq!(agent.context_window(), 272_000);
    agent.session.meta.compaction.reserve_tokens = 272_000;
    agent.session.meta.compaction.threshold_tokens = std::num::NonZeroU64::new(1);
    let server = tokio::spawn(async move {
        let mut ws = connect(&listener).await;
        let request = recv(&mut ws).await;
        assert_eq!(request["tools"][0]["name"], "bash");
        assert!(request.get("context_management").is_none());
        send(&mut ws, done("normal", say("ok"))).await;
    });
    agent
        .turn("next", &Control::new().0)
        .await
        .expect("turn should succeed");
    server.await.expect("mock server task panicked");
}

// Replay the first measured inputs above 64k from the native pilot. Only the
// usage numbers are real; the local history and responses are synthetic.
#[tokio::test]
async fn pilot_self_compaction_is_opt_in_at_64k() {
    for (task, measured) in [("t6", 66_223), ("t7", 65_383)] {
        for enabled in [false, true] {
            let (_temp, listener, mut agent) = seeded().await;
            agent.session.meta.model = "gpt-6.3-astra".into();
            agent.session.meta.effort = "medium".into();
            if enabled {
                let policy = &mut agent.session.meta.compaction;
                policy.enabled = true;
                policy.threshold_tokens = std::num::NonZeroU64::new(64_000);
            }
            let server = tokio::spawn(async move {
                let mut ws = connect(&listener).await;
                let first = recv(&mut ws).await;
                assert_eq!(first["tools"][0]["name"], "bash");
                let mut reply = done("first", say("first answer"));
                reply["response"]["usage"]["input_tokens"] = json!(measured);
                send(&mut ws, reply).await;
                let mut next = recv(&mut ws).await;
                if enabled {
                    assert_eq!(next["tools"], json!([]));
                    send(&mut ws, done("summary", say("pilot handoff"))).await;
                    next = recv(&mut ws).await;
                }
                assert_eq!(next["tools"][0]["name"], "bash");
                assert_eq!(next["input"].to_string().contains("pilot handoff"), enabled);
                send(&mut ws, done("second", say("done"))).await;
            });
            let (control, _) = Control::new();
            agent.turn("first", &control).await.expect("first turn");
            assert_eq!(agent.session.meta.context, measured);
            agent.turn("next", &control).await.expect("next turn");
            server.await.expect("pilot loopback server");
            let log = fs::read_to_string(agent.session.dir.join("events.jsonl"))
                .expect("read compaction events");
            assert_eq!(log.contains("compaction_start"), enabled, "{task}");
            assert!(!log.contains("compaction_failed"), "{task}: summary failed");
        }
    }
}

#[tokio::test]
async fn temporary_summary_rejection_waits_and_retries_the_same_summary() -> anyhow::Result<()> {
    let (_temp, listener, mut agent) = seeded().await;
    agent.settings.context_window = Some(17000);
    let (control, mut events) = Control::new();
    let server = async {
        let mut ws = connect(&listener).await;
        let first = recv(&mut ws).await;
        assert_eq!(first["tools"], json!([]));
        let start = std::time::Instant::now();
        send(
            &mut ws,
            json!({"type":"error", "status":429, "headers":{"Retry-After":"1"}}),
        )
        .await;
        let mut ws = connect(&listener).await;
        assert!(start.elapsed() >= Duration::from_secs(1));
        assert_eq!(recv(&mut ws).await, first);
        send(&mut ws, done("summary", say("handoff"))).await;
        assert!(recv(&mut ws).await.to_string().contains("handoff"));
        send(&mut ws, done("answer", say("done"))).await;
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(10), async {
        tokio::try_join!(server, agent.turn("current request", &control))
    })
    .await??;
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|e| matches!(e, Event::Retry(s) if s.contains("429")))
    );
    Ok(())
}
