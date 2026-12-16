//! SELF memory only. Server-managed compaction is exercised in stored.rs.
use super::*;
use freehand::agent::Event;
use freehand::session::message;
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
    accept_async(l.accept().await.unwrap().0).await.unwrap()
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
        assert!((256..16384).contains(&summary["max_output_tokens"].as_u64().unwrap()));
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
            request["input"][0],
            message("developer", "pinned workspace")
        );
        assert!(request["input"][1].to_string().contains("handoff"));
        assert_eq!(request["input"][2], message("user", "current request"));
        assert!(!request.to_string().contains("old history"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    a.turn("current request", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(c.queued(), ["not for the summary"]);
    while let Ok(e) = events.try_recv() {
        assert!(!matches!(e, Event::Text(_)));
    }
    assert_eq!(a.session.meta.input, 16);
    assert_eq!(a.session.meta.context, 8);
    let dir = &a.session.dir;
    let log = fs::read_to_string(dir.join("events.jsonl")).unwrap();
    assert!(log.contains("compaction_usage") && log.contains("fallback"));
    let archive = fs::read_dir(dir.join("outputs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let raw = fs::read_to_string(archive).unwrap();
    assert!(raw.contains("current request") && raw.contains("old history"));
    let journal = fs::read_to_string(dir.join("journal.jsonl")).unwrap();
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
    .unwrap();
    assert_eq!(s.meta.compaction.keep_recent_tokens, 1);
    assert!(s.input().to_string().contains("handoff"));
}
#[tokio::test]
async fn overflow_after_tool_retries_only_request() {
    for id in [None, Some("resp_rejected")] {
        overflow_after_tool(id).await;
    }
}

async fn overflow_after_tool(id: Option<&'static str>) {
    let (temp, l, mut a) = seeded().await;
    let server = tokio::spawn(async move {
        let mut ws = connect(&l).await;
        recv(&mut ws).await;
        send(&mut ws, done("tool", tool())).await;
        assert!(
            recv(&mut ws)
                .await
                .to_string()
                .contains("function_call_output")
        );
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
        assert!(retry.to_string().contains("function_call_output"));
        assert!(!retry.to_string().contains("old history"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    timeout(
        Duration::from_secs(10),
        a.turn("current request", &Control::new().0),
    )
    .await
    .unwrap()
    .unwrap();
    server.await.unwrap();
    assert_eq!(
        fs::read_to_string(temp.path().join("marker"))
            .unwrap()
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
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("context_length_exceeded"));
    server.await.unwrap();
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
        .unwrap();
        send(&mut ws, done("summary", say("stale"))).await;
        let request = recv(&mut ws).await.to_string();
        assert!(request.contains("external edit") && !request.contains("stale"));
        send(&mut ws, done("answer", say("done"))).await;
    });
    a.turn("latest", &Control::new().0).await.unwrap();
    server.await.unwrap();
    assert_eq!(
        fs::read_dir(a.session.dir.join("outputs")).unwrap().count(),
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
    server.await.unwrap();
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
    a.turn("latest", &Control::new().0).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.input, 16);
    assert!(
        fs::read_to_string(a.session.dir.join("events.jsonl"))
            .unwrap()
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
                response.as_object_mut().unwrap().remove("id");
                response["usage"] = json!({"output_tokens":1});
            }
            send(
                &mut ws,
                json!({"type":"response.failed","response":response}),
            )
            .await;
        };
        let client = async {
            let error = agent.turn("ask", &Control::new().0).await.unwrap_err();
            assert!(error.to_string().contains("context_length_exceeded"));
            let events = fs::read_to_string(agent.session.dir.join("events.jsonl")).unwrap();
            assert!(!events.contains("compaction_start"));
        };
        timeout(Duration::from_secs(6), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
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
    agent.session.save().await.unwrap();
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
    .unwrap();
    assert_eq!(session.meta.context, 156_201);
    let mut agent = Agent::new(settings, session, String::new());
    let server = tokio::spawn(async move {
        let mut ws = connect(&listener).await;
        let request = recv(&mut ws).await;
        assert!(request.get("context_management").is_none());
        assert_eq!(request["tools"][0]["name"], "bash");
        assert_eq!(
            request["input"][4]["encrypted_content"]
                .as_str()
                .unwrap()
                .len(),
            359_376
        );
        assert_eq!(
            request["input"][6]["content"][0]["image_url"]
                .as_str()
                .unwrap()
                .len(),
            120_000
        );
        send(&mut ws, done("normal", say("ok"))).await;
    });
    agent.turn("next", &Control::new().0).await.unwrap();
    server.await.unwrap();
    let dir = &agent.session.dir;
    assert!(
        !fs::read_to_string(dir.join("events.jsonl"))
            .unwrap()
            .contains("compaction_start")
    );
    assert!(
        !fs::read_to_string(dir.join("session.json"))
            .unwrap()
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
                .unwrap()
                .contains("## Goal")
        );
        send(&mut ws, done("summary", say("summary notes"))).await;
        let next = recv(&mut ws).await;
        assert!(
            next["input"][1]["content"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("<summary>\nsummary notes\n</summary>")
        );
        assert!(next.get("max_output_tokens").is_none());
        let mut response = done("two", say("ok"));
        response["response"]
            .as_object_mut()
            .unwrap()
            .remove("usage");
        send(&mut ws, response).await;
    });
    agent.turn("first", &Control::new().0).await.unwrap();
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
    .unwrap();
    let mut agent = Agent::new(settings, session, String::new());
    agent.turn("second", &Control::new().0).await.unwrap();
    server.await.unwrap();
    assert_eq!(agent.session.meta.context, 10_000);
    assert!(
        !fs::read_to_string(agent.session.dir.join("session.json"))
            .unwrap()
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
    agent.turn("next", &Control::new().0).await.unwrap();
    server.await.unwrap();
}
