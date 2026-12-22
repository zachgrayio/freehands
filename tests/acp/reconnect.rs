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
    assert!(fresh.reply(6).await["result"]["configOptions"].is_array());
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
async fn socket_close_after_tool_reports_interruption_without_replay() {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    let (root, server, mut peer) = setup().await;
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
    peer.ask(4, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    finish(&mut ws, "resumed").await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert_eq!(
        std::fs::read(root.path().join("marker")).expect("tool output"),
        b"x"
    );
}
