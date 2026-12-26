//! Drive the SELF fixtures through ACP so both hosts cross the same disk and wire boundaries.
use super::*;
use sha2::{Digest, Sha256};
use std::fs;

fn local(root: &Path, server: &TcpListener) -> Peer {
    Peer::launch(
        root,
        &root.join("home"),
        server,
        &[
            "--tool",
            "bash",
            "--model",
            "model",
            "--context-window",
            "32000",
        ],
    )
}

async fn measured(ws: &mut Ws, id: &str, text: &str, tokens: u64) {
    send(ws, json!({"type":"response.completed","response":{"id":id,"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}],"usage":{"input_tokens":tokens,"output_tokens":3}}})).await;
}

fn read(path: &Path, name: &str) -> anyhow::Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path.join(name))?)?)
}

// Independent serde oracle for src/session/compaction/estimate.rs. Check both
// hashes: accepting a Rust session structurally isn't enough for a cache hit.
fn fingerprint(v: &Value) -> [u8; 32] {
    fn hash(h: &mut Sha256, v: &Value) {
        match v {
            Value::Array(a) => {
                h.update(b"[");
                for (i, item) in a.iter().enumerate() {
                    if i != 0 {
                        h.update(b", ");
                    }
                    hash(h, item);
                }
                h.update(b"]");
            }
            Value::Object(o) => {
                h.update(b"{");
                let sorted: std::collections::BTreeMap<_, _> = o.iter().collect();
                for (i, (key, item)) in sorted.into_iter().enumerate() {
                    if i != 0 {
                        h.update(b", ");
                    }
                    h.update(json!(key).to_string());
                    h.update(b": ");
                    hash(h, item);
                }
                h.update(b"}");
            }
            _ => h.update(v.to_string()),
        }
    }
    let mut h = Sha256::new();
    hash(&mut h, v);
    h.finalize().into()
}

#[tokio::test]
async fn full_self_checkpoint_covers_only_the_submitted_input() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = local(root.path(), &server);
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    let dir = root.path().join("home/sessions").join(&sid);
    peer.send(
        3,
        "session/prompt",
        json!({"sessionId":sid,"prompt":[{"type":"text","text":"cat 猫🐾\n\"escaped\""}]}),
    )
    .await;
    let mut ws = accept(&server).await;
    let mut req = request(&mut ws).await;
    let items = &read(&dir, "transcript.json")?["items"];
    measured(&mut ws, "original", "not in the measurement", 25500).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    let meta = read(&dir, "session.json")?;
    let usage = &meta["compaction_usage"];
    assert_eq!(usage["tokens"], 25500);
    assert_eq!(usage["count"], items.as_array().expect("items").len());
    assert_eq!(usage["prefix"], json!(fingerprint(items)));
    let mut h = Sha256::new();
    h.update(
        json!([
            req["model"],
            "openai-responses",
            req["input"][0]["content"][0]["text"],
            ""
        ])
        .to_string(),
    );
    // The base tool schema excludes workspace-specific edit declarations.
    req["tools"][0]["parameters"]["properties"]
        .as_object_mut()
        .expect("properties")
        .remove("editing");
    h.update(fingerprint(&json!([req["tools"]])));
    let digest: [u8; 32] = h.finalize().into();
    assert_eq!(usage["request"], json!(digest));
    peer.ask(4, &sid).await;
    let delta = request(&mut ws).await;
    assert_eq!(delta["previous_response_id"], "original");
    let updated = &read(&dir, "transcript.json")?["items"];
    measured(&mut ws, "next", "done", 30001).await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    let next = &read(&dir, "session.json")?["compaction_usage"];
    assert_eq!(next["request"], usage["request"]);
    assert_eq!(next["tokens"], 30001);
    assert_eq!(next["count"], updated.as_array().expect("items").len());
    assert_eq!(next["prefix"], json!(fingerprint(updated)));
    Ok(())
}
