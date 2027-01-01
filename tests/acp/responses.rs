//! tests/protocol/responses.rs, through two independent, real executable hosts.
use super::*;
use std::fs;

fn edit() -> Value {
    let args = json!({"action":"eval", "code":"printf x >> marker", "editing":["marker"], "description":"Mark execution"});
    json!({"type":"function_call","name":"bash","call_id":"c1","arguments":args.to_string()})
}

fn completed(id: &str, output: Value) -> Value {
    json!({"type":"response.completed","response":{"id":id,"output":output}})
}

fn calls(dir: &Path) -> anyhow::Result<Value> {
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("session.json"))?)?;
    Ok(meta["calls"].clone())
}

// An unexpected request on either the current socket or a new one is a
// failure, not something for the test to leave waiting on a model reply.
pub(super) async fn rejected(
    peer: &mut Peer,
    ws: &mut Ws,
    server: &TcpListener,
    id: u32,
    expected: &str,
) {
    let reply = tokio::select! {
        reply = peer.reply(id) => reply,
        _ = server.accept() => panic!("unexpected automatic replay"),
        Some(Ok(Message::Text(_))) = ws.next() => panic!("unexpected continuation"),
    };
    assert_eq!(reply["error"]["code"], -32603, "{reply}");
    assert_eq!(reply["error"]["message"], expected);
}

#[tokio::test]
async fn wrong_response_never_runs_tools_or_advances_history() -> anyhow::Result<()> {
    for stale in ["previous", "unrelated"] {
        let (root, server, mut peer) = setup().await;
        peer.init().await;
        let sid = peer.new_session(root.path(), json!([])).await;
        peer.ask(3, &sid).await;
        let mut ws = accept(&server).await;
        request(&mut ws).await;
        send(&mut ws, completed("previous", json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]))).await;
        assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
        peer.ask(4, &sid).await;
        request(&mut ws).await;
        if stale != "previous" {
            send(
                &mut ws,
                json!({"type":"response.created","response":{"id":"current"}}),
            )
            .await;
        }
        send(&mut ws, completed(stale, json!([edit()]))).await;
        rejected(
            &mut peer,
            &mut ws,
            &server,
            4,
            "Turn failed. Check session logs.",
        )
        .await;
        peer.close().await;
        assert!(!root.path().join("marker").exists());
        assert_eq!(calls(&root.path().join("home/sessions").join(sid))?, 1);
    }
    Ok(())
}

#[tokio::test]
async fn duplicate_or_missing_call_ids_reject_the_whole_batch_before_bash() -> anyhow::Result<()> {
    for id in [json!("c1"), json!(""), Value::Null] {
        let (root, server, mut peer) = setup().await;
        peer.init().await;
        let sid = peer.new_session(root.path(), json!([])).await;
        peer.ask(3, &sid).await;
        let mut ws = accept(&server).await;
        request(&mut ws).await;
        let mut invalid = edit();
        invalid["call_id"] = id;
        send(&mut ws, completed("untrusted", json!([edit(), invalid]))).await;
        rejected(
            &mut peer,
            &mut ws,
            &server,
            3,
            "Turn failed. Check session logs.",
        )
        .await;
        peer.close().await;
        assert!(!root.path().join("marker").exists());
        let dir = root.path().join("home/sessions").join(sid);
        assert!(!dir.join("pending.json").exists());
        assert!(!fs::read_to_string(dir.join("transcript.json"))?.contains("function_call"));
    }
    Ok(())
}

#[tokio::test]
async fn invalid_tool_answers_and_resets_empty_budget_then_refusal_ends_turn() -> anyhow::Result<()>
{
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    for n in 0..6 {
        let body = request(&mut ws).await;
        if n == 3 {
            assert_eq!(body["previous_response_id"], "2");
            assert!(
                body["input"][0]["output"]
                    .as_str()
                    .is_some_and(|s| s.contains("Invalid bash arguments")),
                "{body}"
            );
        }
        let output = match n {
            2 => json!([{"type":"function_call","name":"bash","arguments":"{","call_id":"c1"}]),
            5 => {
                json!([{"type":"message","role":"assistant","content":[{"type":"refusal","refusal":"Declined."}]}])
            }
            _ => json!([]),
        };
        send(&mut ws, completed(&n.to_string(), output)).await;
    }
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "refusal");
    peer.close().await;
    let dir = root.path().join("home/sessions").join(sid);
    assert_eq!(calls(&dir)?, 6);
    assert!(fs::read_to_string(dir.join("journal.jsonl"))?.contains("Declined."));
    Ok(())
}

#[tokio::test]
async fn service_error_is_not_mistaken_for_completion() -> anyhow::Result<()> {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    send(
        &mut ws,
        json!({"type":"response.failed","response":{"error":{"message":"Usage limit reached"}}}),
    )
    .await;
    rejected(
        &mut peer,
        &mut ws,
        &server,
        3,
        "Model request failed: Usage limit reached.",
    )
    .await;
    peer.close().await;
    assert_eq!(calls(&root.path().join("home/sessions").join(sid))?, 0);
    Ok(())
}

#[tokio::test]
async fn late_error_cannot_trigger_edit_rollback_and_resubmission() -> anyhow::Result<()> {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let dir = root.path().join("home/sessions").join(&sid);
    let live = dir.join("transcript.json");
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    fs::write(&live, r#"[{"role":"user","content":"edit"}]"#)?;
    send(&mut ws, completed("command", json!([edit()]))).await;
    assert_eq!(request(&mut ws).await["input"][1]["content"], "edit");
    send(
        &mut ws,
        json!({"type":"response.output_text.delta","delta":"started"}),
    )
    .await;
    send(
        &mut ws,
        json!({"type":"error","status":422,"error":{"message":"rejected"}}),
    )
    .await;
    rejected(
        &mut peer,
        &mut ws,
        &server,
        3,
        "Model request failed (HTTP 422): check the request input and model settings.",
    )
    .await;
    peer.close().await;
    let doc: Value = serde_json::from_slice(&fs::read(live)?)?;
    assert_eq!(doc["items"][0]["content"], "edit");
    assert_eq!(fs::read_to_string(root.path().join("marker"))?, "x");
    Ok(())
}

#[tokio::test]
async fn unavailable_after_tool_preserves_the_result_without_replaying_bash() -> anyhow::Result<()>
{
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let dir = root.path().join("home/sessions").join(&sid);
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    send(&mut ws, completed("write", json!([edit()]))).await;
    let delta = request(&mut ws).await;
    assert_eq!(delta["previous_response_id"], "write");
    assert_eq!(delta["input"][0]["type"], "function_call_output");
    send(
        &mut ws,
        json!({"type":"error", "status":503,"error":{"message":"Service temporarily unavailable"}}),
    )
    .await;
    drop(ws);
    let mut ws = tokio::select! {
        socket = accept(&server) => socket,
        reply = peer.reply(3) => panic!("expected a retry, got {reply}"),
    };
    let full = request(&mut ws).await;
    assert!(full.get("previous_response_id").is_none());
    finish(&mut ws, "recovered").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    let doc: Value = serde_json::from_slice(&fs::read(dir.join("transcript.json"))?)?;
    for rows in [&full["input"], &doc["items"]] {
        let outputs: Vec<_> = rows
            .as_array()
            .expect("history")
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .collect();
        assert_eq!(outputs, [&delta["input"][0]]);
    }
    assert_eq!(fs::read_to_string(root.path().join("marker"))?, "x");
    assert!(
        fs::read_to_string(dir.join("events.jsonl"))?
            .lines()
            .any(|line| {
                serde_json::from_str::<Value>(line)
                    .is_ok_and(|e| e["kind"] == "api_error" && e["data"]["status"] == 503)
            })
    );
    Ok(())
}

#[tokio::test]
async fn tool_then_empty_reply_preserves_context_cache_usage_and_reasoning() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let home = root.path().join("home");
    let mut peer = Peer::launch(
        root.path(),
        &home,
        &server,
        &["--tool", "bash", "--model", "model"],
    );
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let dir = home.join("sessions").join(&sid);
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let with_usage = |id, output| {
        let mut body = completed(id, output);
        body["response"]["usage"] =
            json!({"input_tokens":8,"output_tokens":5,"input_tokens_details":{"cached_tokens":4}});
        body
    };
    let message = |text: &str| json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}]);
    let first = request(&mut ws).await;
    let params = &first["tools"][0]["parameters"];
    assert_eq!(params["additionalProperties"], false);
    assert_eq!(params["required"], json!(["action"]));
    let limit = &params["properties"]["timeout_s"];
    assert_eq!(limit["minimum"].as_f64(), Some(1.));
    assert_eq!(limit["maximum"].as_f64(), Some(86400.));
    send(
        &mut ws,
        with_usage(
            "tool",
            json!([{"type":"reasoning","id":"internal","encrypted_content":"opaque"},edit()]),
        ),
    )
    .await;
    let delta = request(&mut ws).await;
    assert_eq!(first["prompt_cache_key"], delta["prompt_cache_key"]);
    assert_eq!(delta["previous_response_id"], "tool");
    send(&mut ws, with_usage("empty", message(" \n\t"))).await;
    let full = request(&mut ws).await;
    assert!(full.get("previous_response_id").is_none());
    let items = full["input"].as_array().expect("full input");
    assert_eq!(items[0], first["input"][0]);
    assert_eq!(
        items[3],
        json!({"type":"reasoning","encrypted_content":"opaque"})
    );
    assert_eq!(json!(&items[5..]), delta["input"]);
    let output = items[5]["output"].as_str().expect("tool output");
    let meter = items[6]["content"][0]["text"]
        .as_str()
        .expect("usage meter");
    assert!(meter.contains("context 8 / 272000 tokens"), "{meter}");
    assert!(meter.contains("fallback window"));
    assert!(meter.contains(&format!(
        "new tool output ~{} tokens",
        output.chars().count().div_ceil(4)
    )));
    send(&mut ws, with_usage("answer", message("done"))).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("session.json"))?)?;
    assert_eq!(meta["calls"], 3);
    assert_eq!(meta["output"], 15);
    assert_eq!(meta["cached"], 12);
    assert_eq!(fs::read_to_string(root.path().join("marker"))?, "x");
    assert_eq!(
        fs::read_to_string(dir.join("journal.jsonl"))?
            .matches("assistant")
            .count(),
        1
    );
    Ok(())
}
