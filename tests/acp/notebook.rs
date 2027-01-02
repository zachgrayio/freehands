use super::*;
use anyhow::{Context, Result, ensure};

#[tokio::test]
async fn notebook_config_selects_one_tool_and_records_real_editor_diffs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let cwd = root.path().join("workspace");
    std::fs::create_dir(&home)?;
    std::fs::create_dir(&cwd)?;
    std::fs::write(home.join("config.json"), r#"{"tool":"ocaml"}"#)?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut client = Peer::launch(root.path(), &home, &server, &[]);
    client.init().await;
    let sid = client.new_session(&cwd, json!([])).await;
    client.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert_eq!(first["tools"][0]["name"], "ocaml");
    let code = r#"let answer = 42 in write "result.txt" [%string "answer %{answer#Base.Int}"];;"#;
    let args = json!({"action":"eval","code":code,"description":"Calculate answer","editing":["result.txt"]});
    send(&mut ws, json!({"type":"response.completed","response":{"id":"resp","output":[{"type":"function_call","name":"ocaml","call_id":"write","arguments":args.to_string()}]}})).await;
    let next = request(&mut ws).await;
    assert_eq!(next["previous_response_id"], "resp");
    assert_eq!(next["store"], false);
    assert_eq!(next["input"][0]["call_id"], "write");
    let reply = next["input"]
        .as_array()
        .context("input")?
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .context("output")?;
    ensure!(
        reply["output"]
            .as_str()
            .is_some_and(|s| s.contains("unit = ()")),
        "{reply}"
    );
    finish(&mut ws, "Done").await;
    assert!(client.reply(3).await.get("error").is_none());
    let edit = client
        .updates
        .iter()
        .find(|u| u["kind"] == "edit")
        .context("Missing ACP edit")?;
    assert_eq!(edit["content"][1]["newText"], "answer 42");
    assert_eq!(
        std::fs::read_to_string(cwd.join("result.txt"))?,
        "answer 42"
    );
    client.close().await;
    Ok(())
}

// Exercise the Agent-level notebook resume contracts from tests/protocol/notebook.rs
// through the CLI, so the same assertions cover both hosts.
fn launch(root: &Path, home: &Path, server: &TcpListener, memory: &str, tool: &str) -> Peer {
    Peer::with_memory(
        root,
        home,
        server,
        &["--tool", tool, "--self-continuation=true"],
        Stdio::inherit(),
        memory,
    )
}

async fn resume(peer: &mut Peer, cwd: &Path, sid: &str) {
    peer.init().await;
    peer.send(
        2,
        "session/resume",
        json!({"sessionId":sid,"cwd":cwd,"mcpServers":[]}),
    )
    .await;
    let reply = peer.reply(2).await;
    assert!(reply.get("result").is_some(), "{reply}");
}

async fn cell(ws: &mut Ws, id: &str, tool: &str, code: &str) -> Result<String> {
    let args = json!({"action":"eval","code":code,"description":"exercise bindings","editing":[]});
    send(ws,json!({"type":"response.completed","response":{"id":id,"output":[{"type":"function_call","name":tool,"call_id":id,"arguments":args.to_string()}]}})).await;
    let body = request(ws).await;
    let result = body["input"]
        .as_array()
        .context("input")?
        .iter()
        .find(|v| v["type"] == "function_call_output" && v["call_id"] == id)
        .context("missing result")?;
    Ok(result["output"].as_str().context("cell output")?.to_owned())
}

fn resets(body: &Value) -> usize {
    body["input"]
        .as_array()
        .expect("input")
        .iter()
        .filter(|item| {
            item["role"] == "developer"
                && item["content"].to_string().contains("notebook was reset")
        })
        .count()
}

#[tokio::test]
async fn bindings_live_between_prompts_but_not_after_session_close() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    for mode in ["self", "api"] {
        let start = || launch(root.path(), home.path(), &server, mode, "javascript");
        let mut peer = start();
        peer.init().await;
        let sid = peer.new_session(root.path(), json!([])).await;
        peer.ask(3, &sid).await;
        let mut ws = accept(&server).await;
        assert_eq!(resets(&request(&mut ws).await), 0);
        let initial = cell(&mut ws, "define", "javascript", "const answer = 21").await?;
        ensure!(initial.contains("new notebook 0"), "{initial}");
        finish(&mut ws, "defined").await;
        assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
        peer.ask(4, &sid).await;
        assert_eq!(resets(&request(&mut ws).await), 0);
        let result = cell(&mut ws, "use", "javascript", "answer * 2").await?;
        ensure!(
            result.contains("42") && result.contains("cell 0"),
            "{result}"
        );
        finish(&mut ws, "used").await;
        assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
        peer.close().await;
        let mut peer = start();
        resume(&mut peer, root.path(), &sid).await;
        peer.ask(3, &sid).await;
        let mut ws = accept(&server).await;
        let resumed = request(&mut ws).await;
        assert_eq!(resets(&resumed), 1, "{resumed}");
        let result = cell(&mut ws, "check", "javascript", "typeof answer").await?;
        ensure!(
            result.contains("undefined") && result.contains("new notebook 0"),
            "{result}"
        );
        finish(&mut ws, "fresh").await;
        assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
        peer.ask(4, &sid).await;
        assert_eq!(resets(&request(&mut ws).await), 0);
        finish(&mut ws, "done").await;
        assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
        peer.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn switch_replaces_only_generated_environment_and_mcp_instructions() -> Result<()> {
    for mode in ["self", "api"] {
        for (before, after) in [("bash", "ocaml"), ("ocaml", "bash")] {
            let root = tempfile::tempdir()?;
            let home = tempfile::tempdir()?;
            let server = TcpListener::bind("127.0.0.1:0").await?;
            std::fs::write(
                home.path().join("config.json"),
                r#"{"mcp_servers":{"docs":{"command":"docs"}}}"#,
            )?;
            let guidance = home.path().join("AGENTS.md");
            std::fs::write(&guidance, "saved guidance")?;
            let mut peer = launch(root.path(), home.path(), &server, mode, before);
            peer.init().await;
            let sid = peer.new_session(root.path(), json!([])).await;
            peer.ask(3, &sid).await;
            let mut ws = accept(&server).await;
            assert_eq!(request(&mut ws).await["tools"][0]["name"], before);
            finish(&mut ws, "original answer").await;
            assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
            peer.close().await;
            std::fs::write(&guidance, "new guidance")?;
            let mut peer = launch(root.path(), home.path(), &server, mode, after);
            resume(&mut peer, root.path(), &sid).await;
            peer.ask(3, &sid).await;
            let mut ws = accept(&server).await;
            let body = request(&mut ws).await;
            assert_eq!(body["tools"][0]["name"], after);
            let input = body["input"].to_string();
            assert_eq!(input.matches("<environment>").count(), 1);
            assert_eq!(input.matches("<mcp_servers>").count(), 1);
            assert_eq!(
                input.contains("tool: OCaml notebook"),
                after == "ocaml",
                "{input}"
            );
            assert_eq!(input.contains("tool: Bash (stateless)"), after == "bash");
            assert_eq!(input.contains("Use Bash to invoke"), after == "bash");
            assert_eq!(input.contains("Use OCaml to invoke"), after == "ocaml");
            assert!(input.contains("On PATH:") && !input.contains("new guidance"));
            assert_eq!(input.contains("saved guidance"), mode == "self");
            assert_eq!(input.contains("original answer"), mode == "self");
            assert_eq!(body.get("previous_response_id").is_some(), mode == "api");
            assert_eq!(resets(&body), usize::from(after == "ocaml"));
            finish(&mut ws, "switched").await;
            assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
            peer.ask(4, &sid).await;
            let next = request(&mut ws).await;
            assert!(next.get("previous_response_id").is_some());
            assert!(!next["input"].to_string().contains("<environment>"));
            assert_eq!(resets(&next), 0);
            finish(&mut ws, "done").await;
            assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
            peer.close().await;
        }
    }
    Ok(())
}

#[tokio::test]
async fn stored_reset_survives_interrupted_tool_exchange_until_clean_answer() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let start = || launch(root.path(), home.path(), &server, "api", "ocaml");
    let mut peer = start();
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert_eq!(resets(&first), 0);
    let prompt = first["instructions"]
        .as_str()
        .context("OCaml instructions")?;
    assert!(prompt.contains("OCaml notebook") && !prompt.contains("transcript.json"));
    finish(&mut ws, "clean").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;

    let mut peer = start();
    resume(&mut peer, root.path(), &sid).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let resumed = request(&mut ws).await;
    assert_eq!(resets(&resumed), 1);
    let clean = resumed["previous_response_id"]
        .as_str()
        .context("clean id")?;
    let output = cell(&mut ws, "wrong-tool", "bash", "echo bad > marker").await?;
    assert!(output.contains("Unknown tool: use ocaml"), "{output}");
    assert!(!root.path().join("marker").exists());
    drop(ws);
    assert!(peer.reply(3).await.get("error").is_some());
    peer.ask(4, &sid).await;
    let mut ws = accept(&server).await;
    let retry = request(&mut ws).await;
    assert_eq!(retry["previous_response_id"], clean);
    assert_eq!(resets(&retry), 1);
    finish(&mut ws, "accepted").await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
    peer.ask(5, &sid).await;
    assert_eq!(resets(&request(&mut ws).await), 0);
    finish(&mut ws, "done").await;
    assert_eq!(peer.reply(5).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn notebook_api_schema_omits_transcript_and_rejects_bash_calls() -> Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = Peer::with_memory(
        root.path(),
        &root.path().join("home"),
        &server,
        &["--tool", "ocaml", "--advertise-editing", "false"],
        Stdio::inherit(),
        "api",
    );
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let body = request(&mut ws).await;
    let prompt = body["instructions"].as_str().context("instructions")?;
    assert!(prompt.contains("OCaml notebook"));
    assert!(prompt.contains("Prefer native OCaml"));
    assert!(prompt.contains("module Data = struct"));
    assert!(prompt.contains("large intermediate values in notebook modules"));
    assert!(!prompt.contains("transcript.json"));
    assert_eq!(body["tools"][0]["name"], "ocaml");
    assert!(body["tools"][0]["parameters"]["properties"]["editing"].is_null());
    let answer = cell(&mut ws, "rejected", "bash", "echo hello >> marker").await?;
    assert!(answer.contains("Unknown tool: use ocaml"), "{answer}");
    finish(&mut ws, "done").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert!(!root.path().join("marker").exists());
    Ok(())
}
