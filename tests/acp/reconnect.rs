//! Exercise editor reconnects over real ACP pipes, never a shared developer home.
use super::*;

#[tokio::test]
async fn repeated_setup_preserves_idle_session_and_checks_bindings() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let servers = json!([{"name":"demo","command":"fixture","args":[],"env":[
        {"name":"A","value":"first"},{"name":"B","value":"second"}]}]);
    let sid = peer.new_session(root.path(), servers.clone()).await;
    let mut args = json!({"sessionId":sid,"cwd":root.path(),"mcpServers":servers});
    args["mcpServers"][0]["env"]
        .as_array_mut()
        .expect("env")
        .reverse();
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    peer.send(4, "session/resume", args.clone()).await;
    assert_eq!(peer.reply(4).await["error"]["code"], 1001);
    finish(&mut ws, "remember this").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.updates.clear();
    let mut changed = args.clone();
    changed["mcpServers"][0]["env"][0]["value"] = json!("secret-marker");
    for bad in [
        changed,
        json!({"sessionId":sid,"cwd":root.path(),"mcpServers":[]}),
        json!({"sessionId":sid,"cwd":root.path().join("home"),"mcpServers":servers}),
    ] {
        peer.send(5, "session/resume", bad).await;
        let reply = peer.reply(5).await;
        assert_eq!(reply["error"]["code"], -32602);
        assert!(!reply.to_string().contains("secret-marker"));
    }
    peer.send(6, "session/resume", args.clone()).await;
    let reply = peer.reply(6).await;
    assert!(reply["result"]["configOptions"].is_array(), "{reply}");
    assert!(peer.updates.is_empty(), "resume replayed history");
    peer.send(7, "session/load", args).await;
    assert!(peer.reply(7).await["result"]["configOptions"].is_array());
    assert!(
        peer.updates
            .iter()
            .any(|msg| msg["content"]["text"] == "remember this")
    );
    peer.close().await;
}

#[tokio::test]
async fn replacing_editor_respects_locks_and_reopens_after_exit() {
    let (root, server, mut owner) = setup().await;
    owner.init().await;
    let sid = owner.new_session(root.path(), json!([])).await;
    let params = json!({"sessionId":sid,"cwd":root.path(),"mcpServers":[]});
    owner.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    finish(&mut ws, "saved before restart").await;
    assert_eq!(owner.reply(3).await["result"]["stopReason"], "end_turn");
    let mut next = Peer::start(root.path(), &server);
    next.init().await;
    for method in ["session/resume", "session/delete", "session/set_title"] {
        let mut req = params.clone();
        if method == "session/set_title" {
            req["title"] = json!("not mine");
        }
        next.send(4, method, req).await;
        let error = &next.reply(4).await["error"];
        assert_eq!(error["code"], 1003, "{method}: {error}");
        assert_eq!(error["data"]["sessionId"], sid);
    }
    // Race a normal editor handoff, without assuming how fast the old process exits.
    next.send(5, "session/resume", params.clone()).await;
    owner.close().await;
    let reply = next.reply(5).await;
    assert!(reply["result"]["configOptions"].is_array(), "{reply}");
    assert!(next.updates.is_empty());
    next.child.kill().await.expect("terminate replacement");
    // Capture through EOF, not just the JSON-RPC reply: cleanup can log
    // diagnostics after the session is restored or during process shutdown.
    let log = root.path().join("recovery.stderr");
    let mut fresh = Peer::launch_with_stderr(
        root.path(),
        &root.path().join("home"),
        &server,
        &["--tool", "bash"],
        std::fs::File::create(&log).expect("recovery log").into(),
    );
    fresh.init().await;
    fresh.send(6, "session/load", params).await;
    let reply = fresh.reply(6).await;
    assert!(reply["result"]["configOptions"].is_array(), "{reply}");
    assert!(
        fresh
            .updates
            .iter()
            .any(|msg| msg["content"]["text"] == "saved before restart")
    );
    fresh.close().await;
    let stderr = std::fs::read_to_string(log).expect("read recovery log");
    assert!(
        !stderr.contains("SetFileSecurityA") && !stderr.contains("DeleteFileA"),
        "{stderr}"
    );
}

#[tokio::test]
async fn inactive_ids_and_idempotent_cleanup() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let session = json!({"sessionId":sid});
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    for id in [4, 5] {
        peer.send(id, "session/close", session.clone()).await;
    }
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "cancelled");
    for id in [4, 5] {
        assert_eq!(peer.reply(id).await["result"], json!({}));
    }
    for method in [
        "session/close",
        "session/delete",
        "session/delete",
        "session/close",
    ] {
        peer.send(6, method, session.clone()).await;
        assert_eq!(peer.reply(6).await["result"], json!({}), "{method}");
    }
    for method in [
        "session/resume",
        "session/load",
        "session/set_title",
        "session/set_config_option",
        "session/prompt",
    ] {
        let args = json!({"sessionId":sid,"cwd":root.path(),"mcpServers":[],"title":"gone","configId":"effort","value":"high","prompt":[{"type":"text","text":"hi"}]});
        peer.send(7, method, args).await;
        let error = &peer.reply(7).await["error"];
        assert_eq!(error["code"], -32002, "{method}: {error}");
        assert_eq!(error["data"], session);
    }
    peer.close().await;
}

#[tokio::test]
async fn cancel_during_default_reconnect_wait() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    drop(ws);
    loop {
        let event = peer.read().await;
        assert_eq!(event["method"], "session/update", "{event}");
        if event.to_string().contains("Reconnecting") {
            assert!(event.to_string().contains("1/100"));
            break;
        }
    }
    peer.cancel(&sid).await;
    let reply = tokio::time::timeout(std::time::Duration::from_secs(3), peer.reply(3))
        .await
        .expect("cancel must interrupt the 5s delay");
    assert_eq!(reply["result"]["stopReason"], "cancelled");
    peer.close().await;
}

async fn retry_setup(limit: u32) -> (tempfile::TempDir, TcpListener, Peer) {
    let root = tempfile::tempdir().expect("tempdir");
    let home = root.path().join("home");
    std::fs::create_dir(&home).expect("home");
    std::fs::write(
        home.join("config.json"),
        json!({"model_retries":limit,"model_retry_delay_ms":10}).to_string(),
    )
    .expect("config");
    let server = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let peer = Peer::start(root.path(), &server);
    (root, server, peer)
}

#[tokio::test]
async fn disabled_retries_and_policy_closes_do_not_replay() {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    for (limit, code) in [(0, CloseCode::Restart), (100, CloseCode::Policy)] {
        let (root, server, mut peer) = retry_setup(limit).await;
        peer.init().await;
        let sid = peer.new_session(root.path(), json!([])).await;
        peer.ask(3, &sid).await;
        let mut ws = accept(&server).await;
        request(&mut ws).await;
        ws.close(Some(CloseFrame {
            code,
            reason: "private-server-text".into(),
        }))
        .await
        .expect("close");
        let reply = tokio::select! {
            reply = peer.reply(3) => reply,
            _ = server.accept() => panic!("unexpected automatic replay"),
        };
        assert_eq!(reply["error"]["code"], -32603);
        assert_eq!(
            reply["error"]["message"],
            "Model connection interrupted. Check completed work before resuming."
        );
        assert!(!reply.to_string().contains("private-server-text"));
        peer.close().await;
    }
}

#[tokio::test]
async fn socket_close_after_tool_reconnects_without_rerunning_the_tool() {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    let (root, server, mut peer) = retry_setup(100).await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    bash(&mut ws, "printf x >> marker").await;
    assert_eq!(request(&mut ws).await["type"], "response.create");
    ws.close(Some(CloseFrame {
        code: CloseCode::Restart,
        reason: "private-server-text".into(),
    }))
    .await
    .expect("send close");
    // Drop the socket both before and after progress, exceeding the old two retries.
    for attempt in 1..=4 {
        let mut ws = tokio::select! {
            next = accept(&server) => next,
            reply = peer.reply(3) => panic!("interrupted: {reply}"),
        };
        let body = request(&mut ws).await;
        assert!(body.get("previous_response_id").is_none());
        assert!(!body.to_string().contains("partial-delta"));
        assert_eq!(
            body["input"]
                .as_array()
                .expect("history")
                .iter()
                .filter(|item| item["type"] == "function_call_output")
                .count(),
            1
        );
        if attempt == 4 {
            finish(&mut ws, "resumed").await;
        } else if attempt == 2 {
            send(
                &mut ws,
                json!({"type":"response.output_text.delta","delta":"partial-delta"}),
            )
            .await;
        }
    }
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    let events = std::fs::read_to_string(
        root.path()
            .join("home/sessions")
            .join(&sid)
            .join("events.jsonl"),
    )
    .expect("session journal");
    let failure = events
        .lines()
        .find(|line| line.contains("api_error"))
        .expect("API failure");
    assert!(failure.contains("WebSocket closed (code 1012); phase=waiting request_bytes="));
    assert!(failure.contains("reused=true idle_ms="));
    assert!(failure.contains("socket_age_ms="));
    assert!(!events.contains("private-server-text"));
    peer.close().await;
    assert_eq!(
        std::fs::read(root.path().join("marker")).expect("tool output"),
        b"x"
    );
}

#[tokio::test]
async fn connection_budget_includes_failed_handshakes_and_resets_after_success() {
    let (root, server, mut peer) = retry_setup(1).await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    drop(ws);
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    finish(&mut ws, "ok").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.ask(4, &sid).await;
    request(&mut ws).await;
    drop(ws);
    drop(server.accept().await.expect("retry"));
    tokio::select! {
        result = peer.reply(4) => assert!(result.get("error").is_some(), "{result}"),
        _ = server.accept() => panic!("reconnect reset the budget"),
    }
    peer.close().await;
}

fn parent_miss() -> Value {
    json!({"type":"error","status":400,"stream_id":"main","error":{"code":"previous_response_not_found","param":"previous_response_id"}})
}

async fn answer(ws: &mut Ws, id: &str) {
    send(ws, json!({"type":"response.completed","response":{"id":id,"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}})).await;
}

// src/agent/transport/tests/continuation.rs through the public editor protocol.
#[tokio::test]
async fn self_continuation_respects_edits_and_only_replays_a_definitive_miss() -> anyhow::Result<()>
{
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    bash(&mut ws, "printf x >> marker").await;
    let delta = request(&mut ws).await;
    assert!(delta["previous_response_id"].is_string());
    assert_eq!(delta["input"].as_array().map(Vec::len), Some(2));
    send(&mut ws, parent_miss()).await;
    let mut ws = tokio::select! {
        next = accept(&server) => next,
        result = peer.reply(3) => panic!("no replay: {result}"),
    };
    let retry = request(&mut ws).await;
    assert!(retry.get("previous_response_id").is_none());
    let items = retry["input"].as_array().expect("history");
    assert_eq!(json!(items[4..]), delta["input"]);
    answer(&mut ws, "two").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    assert_eq!(std::fs::read(root.path().join("marker"))?, b"x");
    peer.ask(4, &sid).await;
    let user = request(&mut ws).await;
    assert_eq!(user["previous_response_id"], "two");
    assert_eq!(user["input"].as_array().map(Vec::len), Some(2));
    assert!(
        user["input"][0]["content"][0]["text"]
            .as_str()
            .is_some_and(|s| s.starts_with("[harness] turn 2"))
    );
    assert_eq!(user["input"][1], first["input"][2]);
    answer(&mut ws, "three").await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
    let path = root
        .path()
        .join("home/sessions")
        .join(&sid)
        .join("transcript.json");
    let edited = freehands::session::message("user", "edited");
    std::fs::write(path, json!({"items":[edited]}).to_string())?;
    peer.ask(5, &sid).await;
    let edit = request(&mut ws).await;
    assert!(edit.get("previous_response_id").is_none());
    assert_eq!(edit["input"][0], first["input"][0]);
    assert_eq!(edit["input"][1], edited);
    answer(&mut ws, "four").await;
    assert_eq!(peer.reply(5).await["result"]["stopReason"], "end_turn");
    peer.ask(6, &sid).await;
    assert_eq!(request(&mut ws).await["previous_response_id"], "four");
    send(
        &mut ws,
        json!({"type":"response.created","response":{"id":"five"}}),
    )
    .await;
    send(&mut ws, parent_miss()).await;
    tokio::select! {
        result = peer.reply(6) => assert!(result.get("error").is_some()),
        _ = server.accept() => panic!("retried after progress"),
    }
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn continuation_requires_the_same_socket_settings_and_replayable_output() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    answer(&mut ws, "one").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.send(
        4,
        "session/set_config_option",
        json!({"sessionId":sid,"configId":"effort","value":"high"}),
    )
    .await;
    assert!(peer.reply(4).await.get("result").is_some());
    peer.ask(5, &sid).await;
    let changed = request(&mut ws).await;
    assert!(changed.get("previous_response_id").is_none());
    assert_eq!(changed["input"][2], first["input"][2]);
    assert_eq!(changed["reasoning"]["effort"], "high");
    answer(&mut ws, "two").await;
    assert_eq!(peer.reply(5).await["result"]["stopReason"], "end_turn");
    peer.ask(6, &sid).await;
    assert_eq!(request(&mut ws).await["previous_response_id"], "two");
    send(&mut ws,json!({"type":"response.completed","response":{"id":"three","output":[{"type":"reasoning","summary":[]},{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}})).await;
    assert_eq!(peer.reply(6).await["result"]["stopReason"], "end_turn");
    peer.ask(7, &sid).await;
    let filtered = request(&mut ws).await;
    assert!(filtered.get("previous_response_id").is_none());
    assert_eq!(filtered["input"][2], first["input"][2]);
    answer(&mut ws, "four").await;
    assert_eq!(peer.reply(7).await["result"]["stopReason"], "end_turn");
    peer.ask(8, &sid).await;
    assert_eq!(request(&mut ws).await["previous_response_id"], "four");
    answer(&mut ws, "one").await;
    assert!(
        peer.reply(8).await.get("error").is_some(),
        "accepted duplicate response id"
    );
    peer.close().await;
}

#[tokio::test]
async fn transient_incremental_error_retries_with_full_input() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    answer(&mut ws, "parent").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.ask(4, &sid).await;
    assert_eq!(request(&mut ws).await["previous_response_id"], "parent");
    send(
        &mut ws,
        json!({"type":"error","status":429,"error":{"message":"busy"}}),
    )
    .await;
    drop(ws);
    let mut ws = tokio::select! {
        next = accept(&server) => next,
        result = peer.reply(4) => panic!("no replay: {result}"),
    };
    let replay = request(&mut ws).await;
    assert!(replay.get("previous_response_id").is_none());
    assert_eq!(replay["input"][2], first["input"][2]);
    assert_eq!(
        replay["input"].as_array().and_then(|a| a.last()),
        Some(&first["input"][2])
    );
    answer(&mut ws, "fresh").await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
    peer.close().await;
}

#[tokio::test]
async fn service_restart_replays_history_without_rerunning_the_tool() -> anyhow::Result<()> {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    bash(&mut ws, "printf x >> marker").await;
    let delta = request(&mut ws).await;
    assert!(delta["previous_response_id"].is_string());
    send(
        &mut ws,
        json!({"type":"response.output_text.delta","delta":"discarded fragment"}),
    )
    .await;
    ws.close(Some(CloseFrame {
        code: CloseCode::Restart,
        reason: "".into(),
    }))
    .await?;
    let mut ws = tokio::select! {
        next = accept(&server) => next,
        result = peer.reply(3) => panic!("no replay: {result}"),
    };
    let full = request(&mut ws).await;
    assert!(full.get("previous_response_id").is_none());
    assert!(!full.to_string().contains("discarded fragment"));
    assert_eq!(
        json!(full["input"].as_array().expect("history")[4..]),
        delta["input"]
    );
    answer(&mut ws, "two").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert_eq!(std::fs::read(root.path().join("marker"))?, b"x");
    let path = root
        .path()
        .join("home/sessions")
        .join(sid)
        .join("transcript.json");
    assert!(!std::fs::read_to_string(path)?.contains("discarded fragment"));
    Ok(())
}

#[tokio::test]
async fn ambiguous_failures_do_not_resubmit_or_keep_the_parent() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let mut wrong = parent_miss();
    wrong["error"]["param"] = json!("model");
    let mut foreign = parent_miss();
    foreign["stream_id"] = json!("other");
    let mut started = parent_miss();
    started["response_id"] = json!("started");
    let mut wrong_status = parent_miss();
    wrong_status["status"] = json!(500);
    for event in [
        wrong,
        foreign,
        started,
        wrong_status,
        json!({"type":"error","status":429,"error":{"code":"insufficient_quota"}}),
        json!({"type":"error","status":503,"headers":{"Retry-After":"120"}}),
        json!({"type":"error","status":400,"error":{"message":"previous_response_not_found"}}),
        json!({"type":"response.created","response":{"id":"new","previous_response_id":"foreign"}}),
    ] {
        peer.ask(3, &sid).await;
        let mut ws = accept(&server).await;
        let req = request(&mut ws).await;
        assert!(req.get("previous_response_id").is_none());
        answer(&mut ws, "parent").await;
        assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
        peer.ask(4, &sid).await;
        assert_eq!(request(&mut ws).await["previous_response_id"], "parent");
        send(&mut ws, event.clone()).await;
        drop(ws);
        tokio::select! {
            result = peer.reply(4) => assert!(result.get("error").is_some(),"{event}: {result}"),
            _ = server.accept() => panic!("retried ambiguous failure: {event}"),
        }
    }
    peer.close().await;
}

#[tokio::test]
async fn mock_answers_binary_probe_before_reading_next_model_request() -> anyhow::Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let addr = server.local_addr()?;
    let client = async {
        let stream = TcpStream::connect(addr).await?;
        let (mut ws, _) = tokio_tungstenite::client_async(format!("ws://{addr}/"), stream).await?;
        let nonce = vec![0xff; 16];
        ws.send(Message::Pong(vec![1].into())).await?;
        ws.send(Message::Ping(nonce.clone().into())).await?;
        assert_eq!(ws.next().await.expect("pong")?, Message::Pong(nonce.into()));
        send(&mut ws, json!({"type":"response.create"})).await;
        Ok::<_, anyhow::Error>(())
    };
    let mock = async {
        let mut ws = accept(&server).await;
        assert_eq!(request(&mut ws).await, json!({"type":"response.create"}));
    };
    let (result, ()) = tokio::join!(client, mock);
    result
}
