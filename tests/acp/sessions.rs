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

#[tokio::test]
async fn peered_acp_sessions_and_cli() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("project");
    std::fs::create_dir(&workspace)?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = Peer::start(root.path(), &server);
    peer.init().await;
    let a = peer.new_session(&workspace, json!([])).await;
    let b = peer.new_session(&workspace, json!([])).await;
    let cli = async |args: &[&str]| -> anyhow::Result<String> {
        let result = timeout(
            WAIT,
            Command::new(env!("CARGO_BIN_EXE_freehands"))
                .current_dir(&workspace)
                .env("FREEHANDS_HOME", root.path().join("home"))
                .env(
                    "FREEHANDS_SESSION",
                    root.path().join("home/sessions").join(&a),
                )
                .arg("peer")
                .args(args)
                .output(),
        )
        .await??;
        anyhow::ensure!(
            result.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(String::from_utf8(result.stdout)?)
    };
    let list: Vec<Value> = serde_json::from_str(&cli(&["list"]).await?)?;
    assert_eq!(list.len(), 2);
    assert!(
        cli(&["say", "--to", &b, "please use codec_core"])
            .await?
            .contains("unconfirmed")
    );
    peer.ask(3, &b).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert!(first["tools"][0]["parameters"]["properties"]["editing"].is_object());
    assert!(
        first["input"]
            .as_array()
            .and_then(|a| a.last())
            .is_some_and(|item| item.to_string().contains("please use codec_core")),
        "{first}"
    );
    bash(&mut ws,"printf 'use codec_core' > \"$FREEHANDS_SESSION/shared.md\"; printf 'change' > integration.txt").await;
    let _ = request(&mut ws).await;
    finish(&mut ws, "done").await;
    let reply = peer.reply(3).await;
    assert!(reply.get("error").is_none(), "{reply}");
    let ctx: Value = serde_json::from_str(&cli(&["context", &b]).await?)?;
    assert_eq!(ctx["shared_md"], "use codec_core");
    assert_eq!(ctx["excerpts"], json!([]));
    assert!(cli(&["diff", &b]).await?.contains("integration.txt"));
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn acp_and_terminal_exchange_intentions_and_retire() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("project");
    let home = root.path().join("home");
    std::fs::create_dir(&workspace)?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut acp = Peer::start(root.path(), &server);
    acp.init().await;
    let session = acp.new_session(&workspace, json!([])).await;
    acp.ask(3, &session).await;
    let mut editor = accept(&server).await;
    let solo = request(&mut editor).await;
    assert!(solo["tools"][0]["parameters"]["properties"]["editing"].is_null());
    bash(
        &mut editor,
        r#"printf 'retire legacy_codec' > "$FREEHANDS_SESSION/shared.md""#,
    )
    .await;
    let _ = request(&mut editor).await;
    finish(&mut editor, "done").await;
    assert!(acp.reply(3).await.get("error").is_none());
    let (tui_server, mut terminal) = pty::start_terminal(&workspace, &home, false).await?;
    terminal.until("Trust this folder").await;
    terminal.type_keys("n");
    terminal.until("Ask anything").await;
    terminal.type_keys("\x1bOQ"); // F2: live peer pane
    terminal.until("retire legacy_codec").await;
    terminal.type_keys("plan\r");
    let mut ui = accept(&tui_server).await;
    let first = request(&mut ui).await;
    assert!(first["tools"][0]["parameters"]["properties"]["editing"].is_object());
    assert!(first["input"].to_string().contains("retire legacy_codec"));
    bash(
        &mut ui,
        r#"printf 'extend codec_core' > "$FREEHANDS_SESSION/shared.md""#,
    )
    .await;
    let _ = request(&mut ui).await;
    finish(&mut ui, "agreed").await;
    terminal.until("agreed").await;
    acp.ask(4, &session).await;
    let next = request(&mut editor).await;
    assert!(
        next["input"].to_string().contains("extend codec_core"),
        "{next}"
    );
    finish(&mut editor, "confirmed").await;
    assert!(acp.reply(4).await.get("error").is_none());
    acp.close().await;
    terminal.type_keys("/quit\r");
    timeout(WAIT, async {
        while terminal.child.try_wait()?.is_none() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    assert_eq!(
        freehands::peer::run(&home, &workspace, freehands::peer::Command::List)?,
        "[]"
    );
    Ok(())
}

#[tokio::test]
async fn worktree_launch_acp_respects_locks_and_exact_load_scope() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let repo = root.path();
    let storage = tempfile::tempdir()?;
    let home = storage.path();
    let git = |dir: &Path, args: &[&str]| -> anyhow::Result<()> {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    let cli = |args: &[&str], success: bool| -> anyhow::Result<String> {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_freehands"))
            .env("FREEHANDS_HOME", home)
            .current_dir(repo)
            .args(args)
            .output()?;
        let text = if success { &out.stdout } else { &out.stderr };
        anyhow::ensure!(out.status.success() == success, "{args:?}: {out:?}");
        Ok(String::from_utf8_lossy(text).trim().into())
    };
    git(repo, &["init", "-q", "-b", "trunk"])?;
    for (k, v) in [
        ("user.name", "Test"),
        ("user.email", "test@example.org"),
        ("commit.gpgsign", "false"),
    ] {
        git(repo, &["config", k, v])?;
    }
    git(repo, &["commit", "-qm", "base", "--allow-empty"])?;
    for bad in [
        "CON",
        "com1.txt",
        "nul",
        "LPT8",
        "trunk",
        "HEAD",
        "../unsafe",
    ] {
        cli(&["worktree", "add", bad], false)?;
    }
    for opt in ["-c", "--resume"] {
        cli(&["--worktree", "test", opt], false)?;
    }
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = Peer::launch(
        repo,
        home,
        &server,
        &["--worktree", "feat/acp", "--base", "trunk"],
    );
    peer.init().await;
    let id = peer.new_session(repo, json!([])).await;
    let wt = freehands::session::resolve(home, &id)?.cwd;
    assert_eq!(
        freehands::workspace::worktree::Layout::discover(&wt)?
            .badge()
            .as_deref(),
        Some("feat/acp")
    );
    assert!(cli(&["worktree"], true)?.contains(&id));
    cli(&["worktree", "rm", "feat/acp"], false)?;
    cli(&["worktree", "finish", "feat/acp"], false)?;
    peer.ask(3, &id).await;
    let mut ws = accept(&server).await;
    let _ = request(&mut ws).await;
    bash(&mut ws, "printf linked > proof").await;
    let _ = request(&mut ws).await;
    finish(&mut ws, "ok").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert_eq!(std::fs::read(wt.join("proof"))?, b"linked");
    assert!(!repo.join("proof").exists());
    assert!(cli(&["sessions"], true)?.contains("[feat/acp]"));
    let mut peer = Peer::launch(repo, home, &server, &[]);
    peer.init().await;
    for (i, cwd) in [(4, repo), (5, wt.as_path())] {
        peer.send(
            i,
            "session/load",
            json!({"sessionId": id, "cwd":cwd,"mcpServers":[]}),
        )
        .await;
        assert_eq!(peer.reply(i).await.get("error").is_some(), i == 4);
    }
    peer.close().await;
    cli(&["worktree", "merge", "feat/acp"], false)?;
    cli(&["worktree", "rm", "feat/acp"], false)?;
    git(&wt, &["add", "proof"])?;
    git(&wt, &["commit", "-qm", "linked"])?;
    let second = cli(&["worktree", "add", "feat-acp", "--base", "trunk"], true)?;
    assert!(second.ends_with("feat-acp-2"), "{second}");
    cli(&["worktree", "rm", &second, "-d"], true)?;
    cli(&["worktree", "merge", "feat/acp"], true)?;
    assert_eq!(std::fs::read(repo.join("proof"))?, b"linked");
    cli(&["worktree", "finish", "feat/acp", "-d"], true)?;
    assert!(!wt.exists());
    Ok(())
}
