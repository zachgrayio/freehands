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
async fn rejected(peer: &mut Peer, ws: &mut Ws, server: &TcpListener, id: u32) {
    let reply = tokio::select! {
        reply = peer.reply(id) => reply,
        _ = server.accept() => panic!("unexpected automatic replay"),
        Some(Ok(Message::Text(_))) = ws.next() => panic!("unexpected continuation"),
    };
    assert_eq!(reply["error"]["code"], -32603, "{reply}");
    assert_eq!(
        reply["error"]["message"],
        "Turn failed. Check Freehands credentials, model and session logs."
    );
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
        rejected(&mut peer, &mut ws, &server, 4).await;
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
        rejected(&mut peer, &mut ws, &server, 3).await;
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
    rejected(&mut peer, &mut ws, &server, 3).await;
    peer.close().await;
    assert_eq!(calls(&root.path().join("home/sessions").join(sid))?, 0);
    Ok(())
}
