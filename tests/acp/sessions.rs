use super::*;

#[tokio::test]
async fn invalid_frames_sessions_and_content_do_not_poison_stdio() {
    let (root, _server, mut peer) = setup().await;
    peer.write("{").await;
    assert_eq!(peer.read().await["error"]["code"], -32700);
    peer.send(0, "session/new", json!({})).await;
    assert_eq!(peer.reply(0).await["error"]["code"], -32600);
    peer.init().await;
    for params in [
        json!({"cwd":".","mcpServers":[]}),
        json!({"cwd":root.path(),"mcpServers":[{"type":"sse","name":"host","url":"http://localhost","headers":[]}]}),
    ] {
        peer.send(2, "session/new", params).await;
        assert_eq!(peer.reply(2).await["error"]["code"], -32602);
    }
    let id = peer.new_session(root.path(), json!([])).await;
    for blocks in [
        json!([]),
        json!([{"type":"audio","data":"AA==","mimeType":"audio/wav"}]),
        json!([{"type":"image","data":"invalid","mimeType":"image/png"}]),
    ] {
        peer.send(3, "session/prompt", json!({"sessionId":id,"prompt":blocks}))
            .await;
        assert_eq!(peer.reply(3).await["error"]["code"], -32602);
    }
    peer.close().await;
}

#[tokio::test]
async fn tools_content_and_history_roundtrip_without_reexecution() {
    let (root, server, mut peer) = setup().await;
    std::fs::write(root.path().join("AGENTS.md"), "UNTRUSTED_PROJECT")
        .expect("failed to write AGENTS.md");
    peer.init().await;
    let id = peer.new_session(root.path(), json!([])).await;
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    peer.send(
        3,
        "session/prompt",
        json!({"sessionId":id,"prompt":[
            {"type":"image","data":png,"mimeType":"image/png"},
            {"type":"resource_link","uri":"file:///demo","name":"ref"},
            {"type":"resource","resource":{"uri":"file:///doc","text":"context"}}
        ]}),
    )
    .await;
    let mut ws = accept(&server).await;
    let req = request(&mut ws).await;
    assert!(!req.to_string().contains("UNTRUSTED_PROJECT"));
    let parts = &req["input"][1]["content"];
    assert_eq!(
        parts[1]["image_url"],
        format!("data:image/png;base64,{png}")
    );
    assert!(
        parts[0]["text"]
            .as_str()
            .expect("prompt part should contain text")
            .contains("file:///demo")
    );
    send(
        &mut ws,
        json!({"type":"response.reasoning_summary_text.delta","delta":"checking"}),
    )
    .await;
    bash(&mut ws, "printf x >> marker; echo hello").await;
    assert!(request(&mut ws).await.to_string().contains("hello"));
    send(
        &mut ws,
        json!({"type":"response.output_text.delta","delta":"✓"}),
    )
    .await;
    finish(&mut ws, "✓").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    assert_eq!(peer.updates[0]["sessionUpdate"], "agent_thought_chunk");
    let start = peer
        .updates
        .iter()
        .find(|v| v["sessionUpdate"] == "tool_call")
        .expect("updates should contain tool_call");
    let end = peer
        .updates
        .iter()
        .find(|v| v["status"] == "completed")
        .expect("updates should contain completed tool_call update");
    assert_eq!(start["toolCallId"], end["toolCallId"]);
    assert_eq!(
        peer.updates
            .iter()
            .filter(|u| u["content"]["text"] == "✓")
            .count(),
        1
    );
    peer.close().await;
    let mut peer = Peer::start(root.path(), &server);
    peer.init().await;
    for (sid, cwd) in [
        (&id[..5], root.path().to_owned()),
        (&id[..], root.path().join("home")),
    ] {
        peer.send(
            4,
            "session/load",
            json!({"sessionId":sid,"cwd":cwd,"mcpServers":[]}),
        )
        .await;
        assert_eq!(peer.reply(4).await["error"]["code"], -32602);
    }
    peer.send(
        5,
        "session/load",
        json!({"sessionId":id,"cwd":root.path(),"mcpServers":[]}),
    )
    .await;
    assert_eq!(peer.reply(5).await["result"], json!({}));
    assert!(peer.updates.iter().any(|u| u["content"]["data"] == png));
    assert!(
        peer.updates
            .iter()
            .any(|u| u["sessionUpdate"] == "tool_call")
    );
    assert_eq!(
        peer.updates.last().expect("updates should not be empty")["content"]["text"],
        "✓"
    );
    assert_eq!(
        std::fs::read(root.path().join("marker")).expect("failed to read marker file"),
        b"x"
    );
    peer.close().await;
}

#[tokio::test]
async fn concurrent_sessions_reject_overlap_and_cancel_independently() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let first = peer.new_session(root.path(), json!([])).await;
    let second = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &first).await;
    let mut waiting = accept(&server).await;
    request(&mut waiting).await;
    peer.ask(4, &first).await;
    assert_eq!(peer.reply(4).await["error"]["code"], -32000);
    peer.ask(5, &second).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    finish(&mut ws, "other").await;
    assert_eq!(peer.reply(5).await["result"]["stopReason"], "end_turn");
    assert_eq!(peer.updates[0]["content"]["text"], "other");
    peer.cancel(&first).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "cancelled");
    peer.ask(6, &first).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    bash(&mut ws, "printf active; sleep 30").await;
    loop {
        let update = peer.read().await;
        if update["params"]["update"]["content"][0]["content"]["text"] == "active" {
            break;
        }
    }
    peer.cancel(&first).await;
    assert_eq!(peer.reply(6).await["result"]["stopReason"], "cancelled");
    peer.ask(7, &first).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    finish(&mut ws, "recovered").await;
    assert_eq!(peer.reply(7).await["result"]["stopReason"], "end_turn");
    peer.close().await;
}

#[tokio::test]
async fn model_limits_are_stop_reasons_and_eof_cleans_up_a_live_command() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let id = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &id).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    send(&mut ws,json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}})).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "max_tokens");
    peer.ask(4, &id).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    bash(&mut ws, "echo started; sleep 30").await;
    loop {
        let msg = peer.read().await;
        if msg["params"]["update"]["sessionUpdate"] == "tool_call_update" {
            break;
        }
    }
    peer.close().await;
    let events = std::fs::read_to_string(
        root.path()
            .join("home/sessions")
            .join(id)
            .join("events.jsonl"),
    )
    .expect("failed to read events.jsonl");
    assert!(events.contains("tool_call"));
    assert!(
        events
            .lines()
            .last()
            .expect("events.jsonl should contain at least one line")
            .contains("turn_interrupted")
    );
}
