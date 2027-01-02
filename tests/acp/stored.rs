//! Exercise tests/protocol/stored.rs through real editor processes on both hosts.
use super::*;

fn stored(root: &Path, server: &TcpListener) -> Peer {
    Peer::with_memory(
        root,
        &root.join("home"),
        server,
        &[
            "--tool",
            "bash",
            "--model",
            "gpt-6.1-sol",
            "--self-continuation=false",
        ],
        Stdio::inherit(),
        "api",
    )
}

async fn complete(ws: &mut Ws, id: &str, output: Value, tokens: u64) {
    send(
        ws,
        json!({"type":"response.completed", "response":{"id":id,"output":output,
        "usage":{"input_tokens":tokens,"output_tokens":5}}}),
    )
    .await;
}

fn answer() -> Value {
    json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":"finished"}]}])
}

fn metadata(dir: &Path) -> anyhow::Result<Value> {
    for name in ["transcript.json", "last_good.json", "pending.json"] {
        assert!(!dir.join(name).exists(), "unexpected {name}");
    }
    let meta: Value = serde_json::from_slice(&std::fs::read(dir.join("session.json"))?)?;
    assert_eq!(meta["mode"], "api");
    assert!(meta.get("compaction_usage").is_none());
    Ok(meta)
}

#[tokio::test]
async fn stored_mode_sends_deltas_and_cancellation_restores_clean_id() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = stored(root.path(), &server);
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let dir = root.path().join("home/sessions").join(&sid);
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert_eq!(first["store"], true);
    assert!(first.get("include").is_none());
    assert_eq!(first["input"][0]["role"], "developer");
    assert_eq!(first["input"][1]["role"], "user");
    assert!(!first.to_string().contains("transcript.json"));
    assert!(
        first["instructions"]
            .as_str()
            .is_some_and(|s| s.starts_with(
                "You are a coding assistant. When done, answer without a tool call.\n\nTool: bash."
            ))
    );
    complete(&mut ws, "clean", answer(), 8).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.ask(4, &sid).await;
    let second = request(&mut ws).await;
    assert_eq!(second["input"], json!([first["input"][1]]));
    assert_eq!(second["previous_response_id"], "clean");
    let tool = json!([{"type":"function_call","name":"bash","call_id":"cmd","arguments":json!({"action":"eval","code":"echo marker","description":"example"}).to_string()}]);
    complete(&mut ws, "partial", tool, 9000).await;
    let next = request(&mut ws).await;
    assert_eq!(next["instructions"], first["instructions"]);
    assert_eq!(next["previous_response_id"], "partial");
    assert_eq!(next["input"][0]["call_id"], "cmd");
    assert_eq!(next["input"][0]["type"], "function_call_output");
    assert!(
        next["input"][0]["output"]
            .as_str()
            .is_some_and(|s| s.contains("marker"))
    );
    assert!(!next.to_string().contains("new tool output"));
    peer.cancel(&sid).await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "cancelled");
    peer.close().await;
    let meta = metadata(&dir)?;
    assert_eq!(meta["clean"], "clean");
    assert_eq!(meta["clean_context"], 8);
    assert_eq!(meta["clean_tool"], "bash");
    assert_eq!(meta["input"], 9008);
    let mut peer = stored(root.path(), &server);
    peer.init().await;
    peer.send(
        2,
        "session/resume",
        json!({"sessionId":sid,"cwd":root.path(),"mcpServers":[]}),
    )
    .await;
    assert!(peer.reply(2).await.get("result").is_some());
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let resumed = request(&mut ws).await;
    assert_eq!(resumed["previous_response_id"], "clean");
    assert_eq!(resumed["input"], second["input"]);
    finish(&mut ws, "ok").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert_eq!(metadata(&dir)?["context"], 8);
    Ok(())
}

#[tokio::test]
async fn api_compaction_only_response_continues_chain_without_local_estimates() -> anyhow::Result<()>
{
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = stored(root.path(), &server);
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert_eq!(
        first["context_management"],
        json!([{"type":"compaction","compact_threshold":483616}])
    );
    complete(
        &mut ws,
        "chain",
        json!([{"type":"compaction","encrypted_content":"opaque"}]),
        7800,
    )
    .await;
    let retry = request(&mut ws).await;
    assert_eq!(retry["previous_response_id"], "chain");
    assert!(!retry.to_string().contains("opaque"));
    assert_eq!(
        retry["input"],
        json!([{"type":"message","role":"developer","content":[{"type":"input_text","text":"Continue and provide the final answer."}]}])
    );
    finish(&mut ws, "ok").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    let dir = root.path().join("home/sessions").join(&sid);
    let meta = metadata(&dir)?;
    assert_eq!(meta["context"], 7800);
    assert_eq!(meta["calls"], 2);
    assert_ne!(meta["clean"], "chain");
    Ok(())
}

#[tokio::test]
async fn three_empty_replies_fail_without_advancing_stored_memory() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = stored(root.path(), &server);
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    for n in 0..3 {
        if n > 0 {
            assert_eq!(request(&mut ws).await, first);
        }
        complete(&mut ws, &format!("empty-{n}"), json!([]), 8).await;
    }
    assert!(peer.reply(3).await.get("error").is_some());
    peer.close().await;
    let dir = root.path().join("home/sessions").join(&sid);
    let meta = metadata(&dir)?;
    assert_eq!(meta["calls"], 3);
    assert_eq!(meta["input"], 24);
    assert!(meta["clean"].is_null());
    Ok(())
}

#[tokio::test]
async fn stored_compaction_keeps_only_server_chain_and_uses_fresh_measurements()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let home = root.path().join("home");
    std::fs::create_dir(&home)?;
    std::fs::write(
        home.join("config.json"),
        r#"{"compaction":{"enabled":true,"threshold_tokens":5000,"keep_recent_tokens":1}}"#,
    )?;
    let mut peer = stored(root.path(), &server);
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert_eq!(first["context_management"][0]["compact_threshold"], 5000);
    complete(
        &mut ws,
        "large",
        json!([{"type":"compaction","encrypted_content":"opaque"},answer()[0]]),
        260000,
    )
    .await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.ask(4, &sid).await;
    let next = request(&mut ws).await;
    assert_eq!(next["previous_response_id"], "large");
    assert_eq!(next["input"], json!([first["input"][1]]));
    assert!(!next.to_string().contains("opaque"));
    complete(&mut ws, "smaller", answer(), 4300).await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
    let updates: Vec<_> = peer
        .updates
        .iter()
        .filter(|u| u["sessionUpdate"] == "usage_update")
        .map(|u| (&u["used"], &u["size"]))
        .collect();
    assert_eq!(json!(updates), json!([[260000, 500000], [4300, 500000]]));
    peer.close().await;
    let dir = home.join("sessions").join(sid);
    let meta = metadata(&dir)?;
    assert_eq!(meta["context"], 4300);
    assert_eq!(meta["input"], 264300);
    assert_eq!(meta["output"], 10);
    assert_eq!(meta["clean"], "smaller");
    let events = std::fs::read_to_string(dir.join("events.jsonl"))?;
    assert!(!events.contains("opaque") && !events.contains("compaction_start"));
    let log = events
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let results: Vec<_> = log
        .iter()
        .filter(|v| v["kind"] == "api_response")
        .map(|v| &v["data"])
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["server_compacted"], true);
    assert_eq!(results[1]["server_compacted"], false);
    assert_eq!(results[1]["incremental"], false);
    assert_eq!(results[1]["mode"], "api");
    assert_eq!(results[1]["usage"]["input_tokens"], 4300);
    Ok(())
}

#[tokio::test]
async fn service_restart_does_not_replay_stored_history() -> anyhow::Result<()> {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = stored(root.path(), &server);
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    assert_eq!(request(&mut ws).await["store"], true);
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
    tokio::select! {
        result = peer.reply(3) => assert!(result.get("error").is_some()),
        _ = server.accept() => panic!("replayed stored memory after restart"),
    }
    peer.close().await;
    let dir = root.path().join("home/sessions").join(sid);
    assert!(metadata(&dir)?["clean"].is_null());
    Ok(())
}

#[tokio::test]
async fn compaction_never_replaces_remote_memory() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = stored(root.path(), &server);
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let dir = root.path().join("home/sessions").join(&sid);
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    assert_eq!(request(&mut ws).await["store"], true);
    complete(&mut ws, "clean", answer(), 8).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.ask(4, &sid).await;
    assert_eq!(request(&mut ws).await["previous_response_id"], "clean");
    send(
        &mut ws,
        json!({"type":"error","code":"context_length_exceeded"}),
    )
    .await;
    super::responses::rejected(
        &mut peer,
        &mut ws,
        &server,
        4,
        "Model request failed: context_length_exceeded; reduce the input or compact the session.",
    )
    .await;
    peer.close().await;
    assert_eq!(metadata(&dir)?["clean"], "clean");
    assert!(!std::fs::read_to_string(dir.join("events.jsonl"))?.contains("compaction_start"));
    Ok(())
}
