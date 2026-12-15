//! Loopback-only Responses tests. Never use a real API key or external service.
use freehand::{
    agent::{Agent, Control},
    auth::{Auth, Settings},
    session::{Mode, Session},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    time::{Duration, timeout},
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

type Socket = WebSocketStream<TcpStream>;
async fn recv(ws: &mut Socket) -> Value {
    let msg = timeout(Duration::from_secs(6), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
async fn send(ws: &mut Socket, event: Value) {
    ws.send(Message::text(event.to_string())).await.unwrap()
}
fn say(text: &str) -> Value {
    json!([{"type":"message","role":"assistant","id":"msg","content":[{"type":"output_text","text":text}]}])
}
fn done(id: &str, output: Value) -> Value {
    json!({"type":"response.completed","response":{"id":id,"output":output,"usage":{"input_tokens":8,"output_tokens":5,"input_tokens_details":{"cached_tokens":4}}}})
}
async fn setup(mode: Mode) -> (tempfile::TempDir, TcpListener, Agent) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let settings = Settings::new(home.clone(), url, Auth::Api, Some("test-key".into())).unwrap();
    let s = Session::open(&home, temp.path(), mode, "model".into(), "low".into(), None).unwrap();
    (
        temp,
        listener,
        Agent::new(settings, s, "test context".into()),
    )
}
fn tool() -> Value {
    json!([{"type":"function_call","id":"fc_1","call_id":"c1","name":"bash","arguments":json!({"command":"echo hello >> marker; echo output","description":"write once"}).to_string()}])
}
async fn steer(ws: &mut Socket) {
    let body = recv(ws).await;
    assert_eq!(body["type"], "response.create");
    assert!(body.get("stream").is_none());
    assert_eq!(body["input"][0]["role"], "developer");
    send(
        ws,
        json!({"type":"response.created","response":{"id":"r1"}}),
    )
    .await;
    assert_eq!(
        recv(ws).await,
        json!({"type":"response.steer","previous_response_id":"r1","input":"change"})
    );
    send(
        ws,
        json!({"type":"response.steer.accepted","steer":{"id":"s1","previous_response_id":"r1"}}),
    )
    .await;
}
#[tokio::test]
async fn automatic_successor_commits_once_and_replays_in_order() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws,json!({"type":"response.incomplete","response":{"id":"r1","output":[],"incomplete_details":{"reason":"steered"}}})).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", say("finished"))).await;
        let next = recv(&mut ws).await;
        assert_eq!(next["input"].as_array().unwrap().len(), 5);
        assert_eq!(next["input"][2]["content"][0]["text"], "change");
        assert!(next["input"][3].get("id").is_none());
        send(&mut ws, done("r3", say("finished"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    a.turn("next", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.calls, 3);
    assert!(c.queued().is_empty());
}
#[tokio::test]
async fn pending_steer_fills_only_requested_stubs_and_never_repeats_tool() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", tool())).await;
        send(&mut ws,json!({"type":"response.steer.pending","sequence_number":3,"steer":{"id":"s1","previous_response_id":"r1"},"reason":"waiting_for_required_input","required_input":[{"type":"function_call_output","call_id":"c1","name":"bash"}]})).await;
        let b = recv(&mut ws).await;
        assert_eq!(b["previous_response_id"], "r1");
        assert_eq!(b["input"].as_array().unwrap().len(), 1);
        assert_eq!(b["input"][0]["call_id"], "c1");
        assert!(b["input"][0]["output"].as_str().unwrap().contains("output"));
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", say("finished"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "hello"
    );
}
#[tokio::test]
async fn stored_mode_sends_deltas_and_cancellation_restores_clean_id() {
    let (_dir, listener, mut a) = setup(Mode::Api).await;
    let (c, _) = Control::new();
    let stop = c.cancel.clone();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        assert_eq!(recv(&mut ws).await["store"], true);
        send(&mut ws, done("clean", say("finished"))).await;
        let second = recv(&mut ws).await;
        assert_eq!(second["input"].as_array().unwrap().len(), 1);
        assert_eq!(second["previous_response_id"], "clean");
        let mut partial = done("partial", tool());
        partial["response"]["usage"]["input_tokens"] = json!(9000);
        send(&mut ws, partial).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "partial");
        stop.cancel();
    });
    a.turn("first", &c).await.unwrap();
    assert!(a.turn("next", &c).await.is_err());
    server.await.unwrap();
    assert_eq!(a.session.meta.context, 8);
    assert_eq!(a.session.input()["previous_response_id"], "clean");
    assert_eq!(a.session.input()["input"], json!([]));
}
#[tokio::test]
async fn rejection_restores_message_for_followup() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", say("finished"))).await;
        send(&mut ws,json!({"type":"response.steer.failed","steer":{"id":"s1","previous_response_id":"r1"},"error":{"code":"successor_creation_failed"}})).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(c.pop().unwrap(), "change");
}

#[tokio::test]
async fn tool_then_empty_reply_preserves_context_cache_usage_and_reasoning() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let first = recv(&mut ws).await;
        assert!(first.get("context_management").is_none());
        let spec = &first["tools"][0];
        assert_eq!(first["tools"].as_array().unwrap().len(), 1);
        assert_eq!(spec["name"], "bash");
        assert_eq!(
            spec["parameters"]["required"],
            json!(["command", "description"])
        );
        assert_eq!(
            spec["parameters"]["properties"]["timeout_s"]["type"],
            "integer"
        );
        assert!(
            first["instructions"]
                .as_str()
                .unwrap()
                .contains("transcript.json")
        );
        let mut output = tool();
        output.as_array_mut().unwrap().insert(
            0,
            json!({"type":"reasoning","id":"internal","encrypted_content":"opaque"}),
        );
        send(&mut ws, done("tool", output)).await;
        let second = recv(&mut ws).await;
        assert_eq!(first["prompt_cache_key"], second["prompt_cache_key"]);
        assert_eq!(
            second["input"][2],
            json!({"type":"reasoning","encrypted_content":"opaque"})
        );
        send(&mut ws, done("empty", say(" \n\t"))).await;
        let third = recv(&mut ws).await;
        assert_eq!(second, third);
        send(&mut ws, done("end", say("done"))).await;
    });
    a.turn("run", &Control::new().0).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.calls, 3);
    assert_eq!(a.session.meta.output, 15);
    assert_eq!(a.session.meta.cached, 12);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "hello"
    );
    let journal = std::fs::read_to_string(a.session.dir.join("journal.jsonl")).unwrap();
    assert_eq!(journal.matches("assistant").count(), 1);
}

#[tokio::test]
async fn three_empty_replies_fail_without_advancing_stored_memory() {
    let (_dir, l, mut a) = setup(Mode::Api).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        let first = recv(&mut ws).await;
        for n in 0..3 {
            if n > 0 {
                assert_eq!(recv(&mut ws).await, first)
            }
            send(&mut ws, done(&format!("empty-{n}"), json!([]))).await;
        }
    });
    let err = a.turn("first", &Control::new().0).await.unwrap_err();
    server.await.unwrap();
    assert!(err.to_string().contains("3 consecutive"));
    assert_eq!(a.session.meta.calls, 3);
    assert!(a.session.input().get("previous_response_id").is_none());
}
#[tokio::test]
async fn invalid_tool_answers_and_resets_empty_budget_then_refusal_ends_turn() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        for n in 0..6 {
            let b = recv(&mut ws).await;
            if n == 3 {
                assert!(
                    b["input"][3]["output"]
                        .as_str()
                        .unwrap()
                        .contains("Invalid bash arguments")
                );
            }
            let output = match n {
                2 => json!([{"type":"function_call","name":"bash","arguments":"{","call_id":"c1"}]),
                5 => {
                    json!([{"type":"message","role":"assistant","content":[{"type":"refusal","refusal":"Declined."}]}])
                }
                _ => json!([]),
            };
            send(&mut ws, done(&n.to_string(), output)).await;
        }
    });
    a.turn("test", &Control::new().0).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.calls, 6);
    assert!(
        std::fs::read_to_string(a.session.dir.join("journal.jsonl"))
            .unwrap()
            .contains("Declined.")
    );
}
#[tokio::test]
async fn mid_call_steer_survives_empty_successor_exactly_once() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", json!([]))).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", json!([]))).await;
        let req = recv(&mut ws).await;
        assert_eq!(req["input"].to_string().matches("change").count(), 1);
        send(&mut ws, done("r3", say("answer"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("ask", &c).await.unwrap();
    server.await.unwrap();
    assert!(c.queued().is_empty());
}
#[tokio::test]
async fn service_error_is_not_mistaken_for_completion() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        recv(&mut ws).await;
        send(&mut ws,json!({"type":"response.failed","response":{"error":{"message":"Usage limit reached"}}})).await;
    });
    let err = a.turn("ask", &Control::new().0).await.unwrap_err();
    server.await.unwrap();
    assert!(err.to_string().contains("Usage limit reached"));
    assert_eq!(a.session.meta.calls, 0);
}
#[tokio::test]
async fn rejected_transcript_edit_is_rolled_back_without_running_tool_again() {
    let (dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        recv(&mut ws).await;
        let mut call = tool();
        let args = json!({"command":r#"echo once >> marker; echo '[{"role":"user","content":"bad edit"}]' > "$ASSISTANT_SESSION/transcript.json""#,"description":"edit transcript"});
        call[0]["arguments"] = json!(args.to_string());
        send(&mut ws, done("r1", call)).await;
        let edited = recv(&mut ws).await;
        assert_eq!(edited["input"][0]["content"], "bad edit");
        send(
            &mut ws,
            json!({"type":"error","status":400,"error":{"message":"Invalid input"}}),
        )
        .await;
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        let fixed = recv(&mut ws).await;
        assert_eq!(fixed["input"][0]["role"], "developer");
        assert_eq!(fixed["input"][3]["call_id"], "c1");
        send(&mut ws, done("r2", say("ok"))).await;
    });
    timeout(Duration::from_secs(12), a.turn("check", &Control::new().0))
        .await
        .unwrap()
        .unwrap();
    server.await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "once"
    );
}

mod compaction {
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
            .push(message("user", &"old history ".repeat(500)));
        agent.session.push(message("assistant", "completed"));
        (temp, listener, agent)
    }
    async fn connect(l: &TcpListener) -> Socket {
        accept_async(l.accept().await.unwrap().0).await.unwrap()
    }
    #[tokio::test]
    async fn fallback_isolated_accounted_archived_and_resumable() {
        let (temp, l, mut a) = seeded().await;
        a.settings.context_window = 17000;
        let (c, mut events) = Control::new();
        c.enqueue("not for the summary".into());
        let server = tokio::spawn(async move {
            let mut ws = connect(&l).await;
            let summary = recv(&mut ws).await;
            assert_eq!(summary["store"], false);
            assert_eq!(summary["tools"], json!([]));
            assert_eq!(summary["model"], "model");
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
            send(&mut ws,json!({"type":"response.failed","response":{"error":{"code":"context_length_exceeded","message":"too large"}}})).await;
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
        a.settings.context_window = 17000;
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
    }
    #[tokio::test]
    async fn cancel_during_summary_preserves_history() {
        let (_temp, l, mut a) = seeded().await;
        a.settings.context_window = 17000;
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
}

#[tokio::test]
async fn compaction_never_replaces_remote_memory() {
    let (_temp, l, mut a) = setup(Mode::Api).await;
    a.settings.context_window = 10;
    a.session.meta.compaction.keep_recent_tokens = 1;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        let body = recv(&mut ws).await;
        assert_eq!(body["store"], true);
        send(
            &mut ws,
            json!({"type":"error","code":"context_length_exceeded"}),
        )
        .await;
    });
    let err = a.turn("latest", &Control::new().0).await.unwrap_err();
    assert!(err.to_string().contains("context_length_exceeded"));
    server.await.unwrap();
}

#[tokio::test]
async fn stored_compaction_keeps_only_server_chain_and_uses_fresh_measurements() {
    use freehand::agent::Event;
    let (_temp, l, mut a) = setup(Mode::Api).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        for (id, tokens) in [("large", 260000), ("smaller", 4300)] {
            let body = recv(&mut ws).await;
            assert_eq!(
                body["context_management"],
                json!([{"type":"compaction","compact_threshold":255616}])
            );
            let mut response = done(id, say("ok"));
            response["response"]["usage"]["input_tokens"] = json!(tokens);
            if id == "large" {
                response["response"]["output"]
                    .as_array_mut()
                    .unwrap()
                    .insert(0, json!({"type":"compaction","encrypted_content":"opaque"}));
            } else {
                assert_eq!(body["previous_response_id"], "large");
                assert_eq!(body["input"].as_array().unwrap().len(), 1);
                assert!(!body.to_string().contains("opaque"));
            }
            send(&mut ws, response).await;
        }
    });
    let (c, mut events) = Control::new();
    a.turn("a", &c).await.unwrap();
    a.turn("b", &c).await.unwrap();
    server.await.unwrap();
    let mut inputs = vec![];
    while let Ok(e) = events.try_recv() {
        if let Event::Usage { context, .. } = e {
            inputs.push(context)
        }
    }
    assert_eq!(inputs, [260000, 4300]);
    assert_eq!(a.session.meta.context, 4300);
    assert_eq!(a.session.meta.input, 264300);
    assert_eq!(a.session.meta.output, 10);
    assert!(!a.session.dir.join("transcript.json").exists());
}

#[tokio::test]
async fn wrong_response_never_runs_tools_or_advances_history() {
    for stale in ["previous", "unrelated"] {
        let (dir, listener, mut a) = setup(Mode::Local).await;
        let server = tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            recv(&mut ws).await;
            send(&mut ws, done("previous", say("ok"))).await;
            recv(&mut ws).await;
            if stale != "previous" {
                send(
                    &mut ws,
                    json!({"type":"response.created","response":{"id":"current"}}),
                )
                .await;
            }
            send(&mut ws, done(stale, tool())).await;
        });
        let (control, _) = Control::new();
        a.turn("first", &control).await.unwrap();
        assert!(a.turn("second", &control).await.is_err());
        server.await.unwrap();
        assert!(!dir.path().join("marker").exists());
        assert_eq!(a.session.meta.calls, 1);
    }
}

#[tokio::test]
async fn interrupted_successor_restores_input_in_order_for_review() {
    for cancel in [false, true] {
        let (_dir, listener, mut a) = setup(Mode::Local).await;
        let (control, mut events) = Control::new();
        control.enqueue("change".into());
        let server = async {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            steer(&mut ws).await;
            send(&mut ws, json!({"type":"response.incomplete","response":{"id":"r1","output":[],"incomplete_details":{"reason":"steered"}}})).await;
            send(
                &mut ws,
                json!({"type":"response.created","response":{"id":"r2"}}),
            )
            .await;
            send(
                &mut ws,
                json!({"type":"response.output_text.delta","delta":"partial"}),
            )
            .await;
            while !matches!(events.recv().await, Some(freehand::agent::Event::Text(_))) {}
            if cancel {
                control.cancel.cancel();
            } else {
                ws.close(None).await.unwrap();
            }
            control.enqueue("later".into());
        };
        let (result, _) = timeout(Duration::from_secs(5), async {
            tokio::join!(a.turn("first", &control), server)
        })
        .await
        .unwrap();
        assert!(result.is_err());
        assert_eq!(control.queued(), ["change", "later"]);
    }
}
