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

// tests/protocol/compaction.rs: restart with a measured input far larger
// than the on-disk text. The visible history alone must not trigger this.
async fn seeded(root: &Path, server: &TcpListener, tokens: u64) -> anyhow::Result<String> {
    let home = root.join("home");
    fs::create_dir_all(&home)?;
    fs::write(
        home.join("config.json"),
        json!({"compaction":{"enabled":true,"threshold_tokens":10000,"keep_recent_tokens":1}})
            .to_string(),
    )?;
    let mut peer = local(root, server);
    peer.init().await;
    let sid = peer.new_session(root, json!([])).await;
    peer.send(
        3,
        "session/prompt",
        json!({"sessionId":sid,"prompt":[{"type":"text","text":"old history ".repeat(500)}]}),
    )
    .await;
    let mut ws = accept(server).await;
    let original = request(&mut ws).await;
    assert_ne!(original["tools"], json!([]));
    measured(&mut ws, "first", "completed", tokens).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    Ok(sid)
}

async fn resume(root: &Path, server: &TcpListener, sid: &str) -> (Peer, Ws) {
    let mut peer = local(root, server);
    peer.init().await;
    peer.send(
        2,
        "session/resume",
        json!({"sessionId":sid,"cwd":root,"mcpServers":[]}),
    )
    .await;
    let reply = peer.reply(2).await;
    assert!(reply.get("result").is_some(), "{reply}");
    peer.send(
        3,
        "session/prompt",
        json!({"sessionId":sid,"prompt":[{"type":"text","text":"current request"}]}),
    )
    .await;
    (peer, accept(server).await)
}

#[tokio::test]
async fn measured_restart_isolated_accounted_archived_and_resumable() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let sid = seeded(root.path(), &server, 25000).await?;
    let dir = root.path().join("home/sessions").join(&sid);
    let (mut peer, mut ws) = resume(root.path(), &server, &sid).await;
    let summary = request(&mut ws).await;
    assert_eq!(summary["tools"], json!([]));
    assert_eq!(summary["store"], false);
    assert!(summary.get("previous_response_id").is_none());
    assert!(summary.get("context_management").is_none());
    assert_eq!(summary["max_output_tokens"], 16384);
    assert!(summary.to_string().contains("old history"));
    assert!(!summary.to_string().contains("current request"));
    let original = fs::read(dir.join("transcript.json"))?;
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
    measured(&mut ws, "summary", "handoff", 22).await;
    let turn = request(&mut ws).await;
    assert!(turn.to_string().contains("current request"));
    assert!(!turn.to_string().contains("old history"));
    assert_eq!(
        turn["input"][2]["content"][0]["text"],
        "The conversation history before this point was compacted into the following summary:\n\n<summary>\nhandoff\n</summary>"
    );
    let pending = read(&dir, "session.json")?;
    assert!(pending.get("compaction_usage").is_none());
    assert_eq!(pending["context"], 25000);
    assert_eq!(fs::read(dir.join("last_good.json"))?, original);
    measured(&mut ws, "answer", "done", 33).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    assert!(
        !peer
            .updates
            .iter()
            .any(|v| v.to_string().contains("hidden"))
    );
    peer.close().await;
    let meta = read(&dir, "session.json")?;
    assert_eq!(meta["input"], 25055);
    assert_eq!(meta["calls"], 3);
    assert_eq!(meta["context"], 33);
    assert_eq!(meta["compaction_usage"]["tokens"], 33);
    let archive = fs::read_dir(dir.join("outputs"))?
        .next()
        .expect("archive")?
        .path();
    assert!(
        archive
            .file_name()
            .expect("name")
            .to_string_lossy()
            .starts_with("compaction-")
    );
    assert_eq!(fs::read(archive)?, original);
    let log = fs::read_to_string(dir.join("events.jsonl"))?;
    assert!(log.contains("compaction_usage") && log.contains("threshold"));
    assert!(!fs::read_to_string(dir.join("journal.jsonl"))?.contains("handoff"));
    let (mut peer, mut ws) = resume(root.path(), &server, &sid).await;
    let resumed = request(&mut ws).await;
    assert!(resumed.to_string().contains("handoff"));
    assert!(!resumed.to_string().contains("old history"));
    finish(&mut ws, "ok").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert!(
        read(&dir, "session.json")?
            .get("compaction_usage")
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn failed_or_cancelled_summary_preserves_history_and_concurrent_edits() -> anyhow::Result<()>
{
    for case in ["edited", "cancel", "empty"] {
        let root = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let sid = seeded(root.path(), &server, 25000).await?;
        let dir = root.path().join("home/sessions").join(&sid);
        let (mut peer, mut ws) = resume(root.path(), &server, &sid).await;
        assert_eq!(request(&mut ws).await["tools"], json!([]));
        let edited = case == "edited";
        let expected = if edited {
            "external edit"
        } else {
            "old history"
        };
        if case == "cancel" {
            peer.cancel(&sid).await;
            assert_eq!(peer.reply(3).await["result"]["stopReason"], "cancelled");
        } else {
            if edited {
                fs::write(
                    dir.join("transcript.json"),
                    json!({"items":[freehands::session::message("user","external edit")]})
                        .to_string(),
                )?;
            }
            measured(&mut ws, "summary", if edited { "stale" } else { "" }, 22).await;
            let next = request(&mut ws).await.to_string();
            assert!(next.contains(expected) && !next.contains("stale"));
            measured(&mut ws, "answer", "done", 33).await;
            assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
            assert_eq!(read(&dir, "session.json")?["input"], 25055);
            assert!(fs::read_to_string(dir.join("events.jsonl"))?.contains("compaction_failed"));
        }
        peer.close().await;
        assert!(fs::read_to_string(dir.join("transcript.json"))?.contains(expected));
        assert_eq!(fs::read_dir(dir.join("outputs"))?.count(), 0);
    }
    Ok(())
}

#[tokio::test]
async fn only_rejected_summary_shrinks_and_temporary_rejection_repeats_it() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let sid = seeded(root.path(), &server, 25000).await?;
    let (mut peer, mut ws) = resume(root.path(), &server, &sid).await;
    let first = request(&mut ws).await;
    assert_eq!(first["tools"], json!([]));
    send(
        &mut ws,
        json!({"type":"error","status":429,"headers":{"Retry-After":"0"}}),
    )
    .await;
    let mut ws = accept(&server).await;
    assert_eq!(request(&mut ws).await, first);
    send(
        &mut ws,
        json!({"type":"response.failed","response":{"error":{"code":"context_length_exceeded"}}}),
    )
    .await;
    let mut ws = accept(&server).await;
    let shorter = request(&mut ws).await;
    assert_eq!(shorter["tools"], json!([]));
    assert!(shorter.to_string().len() < first.to_string().len());
    assert!(shorter.to_string().contains("Middle omitted"));
    measured(&mut ws, "summary", "handoff", 22).await;
    assert!(request(&mut ws).await.to_string().contains("handoff"));
    finish(&mut ws, "done").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn overflow_after_tool_retries_only_request_and_only_once() -> anyhow::Result<()> {
    for repeat in [false, true] {
        let root = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let sid = seeded(root.path(), &server, 8).await?;
        let (mut peer, mut ws) = resume(root.path(), &server, &sid).await;
        assert!(request(&mut ws).await.to_string().contains("old history"));
        bash(&mut ws, "echo once >> marker").await;
        let next = request(&mut ws).await;
        assert!(next.get("previous_response_id").is_some());
        assert!(next.to_string().contains("function_call_output"));
        send(&mut ws,json!({"type":"response.failed","response":{"id":"rejected","error":{"code":"context_length_exceeded","message":"too large"}}})).await;
        let mut ws = accept(&server).await;
        for (id, content) in [("summary", "old history"), ("task", "current request")] {
            let step = request(&mut ws).await;
            assert_eq!(step["tools"], json!([]));
            assert!(step.to_string().contains(content));
            measured(&mut ws, id, "notes", 11).await;
        }
        let retry = request(&mut ws).await;
        assert!(retry.get("previous_response_id").is_none());
        let body = retry.to_string();
        assert!(
            body.contains("function_call_output") && body.contains("Current Task (Early Messages)")
        );
        assert!(!body.contains("old history"));
        if repeat {
            send(
                &mut ws,
                json!({"type":"error","status":400,"code":"context_length_exceeded"}),
            )
            .await;
            assert!(peer.reply(3).await.get("error").is_some());
        } else {
            finish(&mut ws, "done").await;
            assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
        }
        peer.close().await;
        assert_eq!(
            fs::read_to_string(root.path().join("marker"))?
                .lines()
                .count(),
            1
        );
        let dir = root.path().join("home/sessions").join(&sid);
        assert_eq!(
            fs::read_to_string(dir.join("events.jsonl"))?
                .matches("compaction_start")
                .count(),
            1
        );
        assert!(fs::read_to_string(dir.join("transcript.json"))?.contains("notes"));
    }
    Ok(())
}

#[tokio::test]
async fn overflow_with_generation_evidence_never_replays() -> anyhow::Result<()> {
    for evidence in ["delta", "output", "usage"] {
        let root = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let sid = seeded(root.path(), &server, 8).await?;
        let (mut peer, mut ws) = resume(root.path(), &server, &sid).await;
        assert!(request(&mut ws).await.to_string().contains("old history"));
        let mut response =
            json!({"id":"started","status":"failed","error":{"code":"context_length_exceeded"}});
        if evidence == "delta" {
            send(&mut ws,json!({"type":"response.output_text.delta","response_id":"started","delta":"partial"})).await;
        } else if evidence == "output" {
            response["output"] = json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":"partial"}]}]);
        } else {
            response.as_object_mut().expect("response").remove("id");
            response["usage"] = json!({"output_tokens":1});
        }
        send(
            &mut ws,
            json!({"type":"response.failed","response":response}),
        )
        .await;
        tokio::select! {
            reply=peer.reply(3) => assert!(reply.get("error").is_some()),
            _=server.accept() => panic!("unexpected replay after {evidence}"),
        }
        peer.close().await;
        let dir = root.path().join("home/sessions").join(&sid);
        assert!(!fs::read_to_string(dir.join("events.jsonl"))?.contains("compaction_start"));
    }
    Ok(())
}

// Same two measured pilot turns as tests/protocol/compaction.rs. A measured
// context can cross 64k long before the synthetic text is that large.
#[tokio::test]
async fn pilot_self_compaction_is_opt_in_at_64k() -> anyhow::Result<()> {
    for tokens in [66_223, 65_383] {
        for enabled in [false, true] {
            let root = tempfile::tempdir()?;
            let home = root.path().join("home");
            fs::create_dir_all(&home)?;
            fs::write(
                home.join("config.json"),
                json!({"compaction":{"enabled":enabled,"threshold_tokens":64000,"keep_recent_tokens":1}}).to_string(),
            )?;
            let server = TcpListener::bind("127.0.0.1:0").await?;
            let mut peer = Peer::launch(
                root.path(),
                &home,
                &server,
                &["--tool", "bash", "--model", "gpt-6.3-astra"],
            );
            peer.init().await;
            let sid = peer.new_session(root.path(), json!([])).await;
            let dir = home.join("sessions").join(&sid);
            peer.send(3, "session/prompt", json!({"sessionId":sid,"prompt":[{"type":"text","text":"old history ".repeat(500)}]})).await;
            let mut ws = accept(&server).await;
            let first = request(&mut ws).await;
            assert_eq!(first["tools"][0]["name"], "bash");
            assert_eq!(first["reasoning"]["context"], "all_turns");
            assert_eq!(first["text"], json!({"verbosity":"low"}));
            measured(&mut ws, "one", "first answer", tokens).await;
            assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
            assert_eq!(read(&dir, "session.json")?["context"], tokens);
            peer.ask(4, &sid).await;
            let mut next = request(&mut ws).await;
            if enabled {
                assert_eq!(next["tools"], json!([]));
                measured(&mut ws, "summary", "pilot handoff", 300).await;
                next = request(&mut ws).await;
            }
            assert_eq!(next["tools"][0]["name"], "bash");
            assert_eq!(next["input"].to_string().contains("pilot handoff"), enabled);
            measured(&mut ws, "two", "done", 500).await;
            assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
            peer.close().await;
            let events = fs::read_to_string(dir.join("events.jsonl"))?;
            assert_eq!(events.contains("compaction_start"), enabled);
            assert!(!events.contains("compaction_failed"));
        }
    }
    Ok(())
}
