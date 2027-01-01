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
    let parts = &req["input"][2]["content"];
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
    assert_eq!(
        peer.reply(5).await["result"]["configOptions"][0]["id"],
        "model"
    );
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
    assert_eq!(peer.reply(4).await["error"]["code"], 1001);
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
    let (code, ready) = barrier::command("printf active")
        .await
        .expect("tool barrier");
    bash(&mut ws, &code).await;
    let _blocked = ready.accept().await.expect("tool started");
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
    let (code, ready) = barrier::command("echo started")
        .await
        .expect("tool barrier");
    bash(&mut ws, &code).await;
    let _blocked = ready.accept().await.expect("tool started");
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

#[test]
fn desktop_executable_identity() -> anyhow::Result<()> {
    // X11 derives WM_CLASS from the real executable, not the Bazel label or argv[0].
    let name = if option_env!("FH_REFERENCE_EDITOR").is_some() {
        "freehands"
    } else {
        "freehands-rust"
    };
    let expected = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let host = std::path::Path::new(crate::host::executable());
    assert!(host.ends_with(&expected), "{host:?}");
    let resolved = std::fs::canonicalize(host)?;
    assert!(resolved.ends_with(&expected), "{resolved:?}");
    Ok(())
}

#[tokio::test]
async fn blood_peer_cli_with_reference_editor() -> anyhow::Result<()> {
    let Some(editor) = option_env!("FH_REFERENCE_EDITOR") else {
        return Ok(());
    };
    peer_cli_against(&crate::host::resolve(editor)).await
}

#[tokio::test]
async fn peered_acp_sessions_and_cli() -> anyhow::Result<()> {
    peer_cli_against(crate::host::executable()).await
}

async fn peer_cli_against(editor: &str) -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("project");
    std::fs::create_dir(&workspace)?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = Peer::from_executable(
        editor,
        root.path(),
        &root.path().join("home"),
        &server,
        &["--tool", "bash"],
        Stdio::inherit(),
        "self",
    );
    peer.init().await;
    let a = peer.new_session(&workspace, json!([])).await;
    let b = peer.new_session(&workspace, json!([])).await;
    let cli = async |args: &[&str]| -> anyhow::Result<String> {
        let result = Command::new(crate::host::executable())
            .current_dir(&workspace)
            .env("FREEHANDS_HOME", root.path().join("home"))
            .env(
                "FREEHANDS_SESSION",
                root.path().join("home/sessions").join(&a),
            )
            .arg("peer")
            .args(args)
            .output()
            .await?;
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
    bash(&mut ws,"printf 'use codec_core' > \"$FREEHANDS_SESSION/outbox.md\"; printf 'change' > integration.txt").await;
    let _ = request(&mut ws).await;
    finish(&mut ws, "done").await;
    let reply = peer.reply(3).await;
    assert!(reply.get("error").is_none(), "{reply}");
    let ctx: Value = serde_json::from_str(&cli(&["context", &b]).await?)?;
    assert_eq!(ctx["outbox_md"], "use codec_core");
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
    assert!(solo["tools"][0]["parameters"]["properties"]["editing"].is_object());
    bash(
        &mut editor,
        r#"printf 'retire legacy_codec' > "$FREEHANDS_SESSION/outbox.md""#,
    )
    .await;
    let _ = request(&mut editor).await;
    finish(&mut editor, "done").await;
    assert!(acp.reply(3).await.get("error").is_none());
    let (tui_server, mut terminal) = pty::start_terminal(&workspace, &home, false).await?;
    terminal.skip_project().await;
    terminal.type_keys("\x1bOQ"); // F2: live peer pane
    terminal.until("retire legacy_codec").await;
    terminal.type_keys("plan\r");
    let mut ui = accept(&tui_server).await;
    let first = request(&mut ui).await;
    assert!(first["tools"][0]["parameters"]["properties"]["editing"].is_object());
    assert!(first["input"].to_string().contains("retire legacy_codec"));
    bash(
        &mut ui,
        r#"printf 'extend codec_core' > "$FREEHANDS_SESSION/outbox.md""#,
    )
    .await;
    let _ = request(&mut ui).await;
    finish(&mut ui, "agreed").await;
    terminal.until("Worked for").await;
    terminal.type_keys("\x1bOQ"); // Close F2 so only the conversation can show the new path.
    acp.ask(4, &session).await;
    let next = request(&mut editor).await;
    assert!(
        next["input"].to_string().contains("extend codec_core"),
        "{next}"
    );
    let args = json!({"action":"eval","code":"echo hello >foo.md", "editing":["foo.md"], "description":"Create a greeting"});
    send(
        &mut editor,
        json!({"type":"response.completed","response":{
            "id":"write", "output":[{"type":"function_call", "name":"bash", "call_id":"edit",
            "arguments":args.to_string()}]
        }}),
    )
    .await;
    let _ = request(&mut editor).await;
    assert!(workspace.join("foo.md").is_file());
    finish(&mut editor, "confirmed").await;
    assert!(acp.reply(4).await.get("error").is_none());
    terminal.until("A foo.md").await;
    // Use the actual session reader, not the screen alone. A passive peer
    // comparison must remain readable after the file changes, but must not
    // authorize restoring a file in another agent's workspace.
    let observer = freehands::session::browse(&home, None)?
        .into_iter()
        .find(|s| s.id != session)
        .expect("terminal session");
    let dir = home.join("sessions").join(observer.id);
    let rows = std::fs::read_to_string(dir.join("journal.jsonl"))?;
    let diffs: Vec<Value> = rows
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|row| row["role"] == "peer_diff")
        .collect();
    assert_eq!(diffs.len(), 1, "{rows}");
    let (title, patch, actions) = freehands::session::journal::read_diff(
        &dir,
        diffs[0]["text"].as_str().expect("peer diff id"),
    )?;
    assert_eq!(title, format!("Peer {} · Turn changes", &session[..8]));
    assert!(actions.is_empty() && patch.contains("+hello"), "{patch}");
    std::fs::write(workspace.join("foo.md"), "later")?;
    terminal.click_label("A foo.md");
    terminal.until("+hello").await;
    acp.close().await;
    terminal.type_keys("/quit\r");
    assert!(terminal.child.wait()?.success());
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
        let out = std::process::Command::new(crate::host::executable())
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
    std::fs::write(home.join("config.json"), r#"{"tool":"bash"}"#)?;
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

#[tokio::test]
async fn editor_session_management_roundtrip() {
    let (root, server, mut peer) = setup().await;
    peer.send(1, "initialize", json!({"protocolVersion":1}))
        .await;
    let init = peer.reply(1).await;
    let caps = &init["result"]["agentCapabilities"];
    for key in ["list", "resume", "close", "title", "delete"] {
        assert!(
            caps["sessionCapabilities"][key].is_object(),
            "{key}: {init}"
        );
    }
    assert!(caps["auth"]["status"].is_object());
    peer.send(2, "auth/status", json!({})).await;
    assert_eq!(
        peer.reply(2).await["result"],
        json!({"state":"authenticated"})
    );
    let sid = peer.new_session(root.path(), json!([])).await;
    let session = json!({"sessionId":sid});
    peer.send(3, "session/delete", session.clone()).await;
    assert!(peer.reply(3).await["error"].is_object());
    peer.send(
        4,
        "session/set_title",
        json!({"sessionId":sid,"title":"  Rename me  "}),
    )
    .await;
    assert_eq!(peer.reply(4).await["result"]["title"], "Rename me");
    for (option, value) in [("effort", "invalid"), ("model", ""), ("mode", "api")] {
        peer.send(
            5,
            "session/set_config_option",
            json!({"sessionId":sid,"configId":option,"value":value}),
        )
        .await;
        assert_eq!(peer.reply(5).await["error"]["code"], -32602);
    }
    for (option, value) in [("model", "gpt-5"), ("effort", "high")] {
        peer.send(
            6,
            "session/set_config_option",
            json!({"sessionId":sid,"configId":option,"value":value}),
        )
        .await;
        let response = peer.reply(6).await;
        let options = response["result"]["configOptions"]
            .as_array()
            .expect("config options");
        assert!(
            options
                .iter()
                .any(|o| o["id"] == option && o["currentValue"] == value)
        );
    }
    peer.ask(7, &sid).await;
    let mut ws = accept(&server).await;
    let req = request(&mut ws).await;
    assert_eq!(req["model"], "gpt-5");
    assert_eq!(req["reasoning"]["effort"], "high");
    finish(&mut ws, "History").await;
    assert_eq!(peer.reply(7).await["result"]["stopReason"], "end_turn");
    peer.send(8, "session/close", session.clone()).await;
    assert_eq!(peer.reply(8).await["result"], json!({}));
    peer.send(
        9,
        "session/set_title",
        json!({"sessionId":sid,"title":"Closed"}),
    )
    .await;
    assert_eq!(peer.reply(9).await["result"]["title"], "Closed");
    for params in [json!({"cwd":"relative"}), json!({"cursor":"invalid"})] {
        peer.send(10, "session/list", params).await;
        assert_eq!(peer.reply(10).await["error"]["code"], -32602);
    }
    peer.send(11, "session/list", json!({"cwd":root.path()}))
        .await;
    let page = peer.reply(11).await;
    let row = &page["result"]["sessions"][0];
    assert_eq!(row["sessionId"], sid);
    assert_eq!(row["title"], "Closed");
    assert!(row["updatedAt"].is_string());
    peer.updates.clear();
    peer.send(
        12,
        "session/resume",
        json!({"sessionId":sid,"cwd":root.path(),"mcpServers":[]}),
    )
    .await;
    let resume = peer.reply(12).await;
    assert_eq!(resume["result"]["configOptions"][1]["currentValue"], "high");
    assert!(peer.updates.is_empty(), "resume replayed journal");
    peer.ask(13, &sid).await;
    let mut ws = accept(&server).await;
    assert!(request(&mut ws).await.to_string().contains("History"));
    peer.send(14, "session/close", session.clone()).await;
    assert_eq!(peer.reply(13).await["result"]["stopReason"], "cancelled");
    assert_eq!(peer.reply(14).await["result"], json!({}));
    peer.send(15, "session/delete", json!({"sessionId":&sid[..8]}))
        .await;
    assert_eq!(peer.reply(15).await["error"]["code"], -32602);
    peer.send(16, "session/delete", session).await;
    assert_eq!(peer.reply(16).await["result"], json!({}));
    assert!(root.path().join("home/trash").join(&sid).is_dir());
    peer.send(17, "session/list", json!({})).await;
    assert_eq!(peer.reply(17).await["result"]["sessions"], json!([]));
    peer.close().await;
}

#[tokio::test]
async fn session_picker_paginates_equal_timestamps_and_filters_before_paging() -> anyhow::Result<()>
{
    let (root, _server, mut peer) = setup().await;
    peer.init().await;
    let id = peer.new_session(root.path(), json!([])).await;
    let sessions = root.path().join("home/sessions");
    let mut row: Value =
        serde_json::from_slice(&std::fs::read(sessions.join(id).join("session.json"))?)?;
    for _ in 0..50 {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = sessions.join(&id);
        std::fs::create_dir(&dir)?;
        row["id"] = id.into();
        std::fs::write(dir.join("session.json"), serde_json::to_vec(&row)?)?;
    }
    let other = peer.new_session(&root.path().join("home"), json!([])).await;
    peer.send(3, "session/list", json!({"cwd":root.path()}))
        .await;
    let first = peer.reply(3).await;
    let cursor = first["result"]["nextCursor"]
        .as_str()
        .expect("another page");
    peer.send(
        4,
        "session/list",
        json!({"cwd":root.path(),"cursor":cursor}),
    )
    .await;
    let last = peer.reply(4).await;
    assert!(last["result"].get("nextCursor").is_none());
    let mut seen = std::collections::HashSet::new();
    for page in [&first, &last] {
        for row in page["result"]["sessions"]
            .as_array()
            .expect("page of sessions")
        {
            let id = row["sessionId"].as_str().expect("id");
            assert_ne!(id, other);
            assert!(seen.insert(id), "duplicate {id}");
        }
    }
    assert_eq!(seen.len(), 51);
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn usage_reports_latest_context_and_cumulative_cost_when_known() {
    let root = tempfile::tempdir().expect("temporary project");
    let server = TcpListener::bind("127.0.0.1:0").await.expect("test server");
    let mut peer = Peer::launch(
        root.path(),
        &root.path().join("home"),
        &server,
        &[
            "--tool",
            "bash",
            "--model",
            "unpriced",
            "--context-window",
            "64000",
        ],
    );
    peer.init().await;
    let id = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &id).await;
    let mut ws = accept(&server).await;
    for (turn, used, price, total) in [
        (3, 100, Some(0.25), Some(0.25)),
        (4, 150, Some(0.5), Some(0.75)),
        (5, 120, None, None),
    ] {
        if turn != 3 {
            peer.ask(turn, &id).await;
        }
        request(&mut ws).await;
        send(&mut ws, json!({"type":"response.completed","response":{
            "id":format!("response-{turn}"),
            "usage":{"input_tokens":used,"output_tokens":10,"cost_usd":price},
            "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]
        }})).await;
        assert_eq!(peer.reply(turn).await["result"]["stopReason"], "end_turn");
        let mut expected = json!({"sessionUpdate":"usage_update","used":used,"size":64000});
        if let Some(amount) = total {
            expected["cost"] = json!({"amount":amount,"currency":"USD"});
        }
        let usage: Vec<_> = peer
            .updates
            .drain(..)
            .filter(|u| u["sessionUpdate"] == "usage_update")
            .collect();
        assert_eq!(usage, [expected]);
    }
    peer.close().await;
}

#[tokio::test]
async fn usage_reports_self_working_budget_instead_of_full_window() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut peer = Peer::launch(
        root.path(),
        &root.path().join("home"),
        &server,
        &[
            "--tool",
            "bash",
            "--model",
            "gpt-6.3-astra",
            "--context-window",
            "1050000",
        ],
    );
    peer.init().await;
    let id = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &id).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    finish(&mut ws, "done").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    let usage = peer
        .updates
        .iter()
        .find(|u| u["sessionUpdate"] == "usage_update")
        .expect("missing usage update");
    assert_eq!(usage["size"], 250_000);
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn guidance_matches_workspace_context_for_each_new_session() -> anyhow::Result<()> {
    use freehands::workspace::{Context, set_trust};
    use std::fs;
    let root = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    // Model macOS /var -> /private/var even on Linux. The user's skill
    // path retains its spelling; workspace trust uses the physical root.
    #[cfg(unix)]
    let home = {
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(root.path(), &alias)?;
        alias.join("home")
    };
    #[cfg(not(unix))]
    let home = root.path().join("home");
    let mut peer = Peer::launch(root.path(), &home, &server, &["--tool", "bash"]);
    let repo = root.path().join("project");
    let cwd = repo.join("sub");
    fs::create_dir_all(repo.join(".git"))?;
    fs::create_dir_all(&cwd)?;
    fs::create_dir_all(&home)?;
    fs::write(home.join("AGENTS.md"), "personal")?;
    fs::write(repo.join("AGENTS.md"), "repo-policy")?;
    fs::write(cwd.join("CLAUDE.md"), "sub-policy")?;
    for (dir, description) in [
        (home.join("skills/one"), "user-skill"),
        (repo.join(".agents/skills/one"), "shadowed"),
        (cwd.join(".freehands/skills/two"), "a & <b>"),
        (
            repo.join(".freehand/skills/private"),
            "manual\ndisable-model-invocation: yes",
        ),
    ] {
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("SKILL.md"),
            format!("---\ndescription: {description}\n---\nsecret-skill-body"),
        )?;
    }
    peer.init().await;
    for trusted in [false, true, false] {
        set_trust(&home, &repo, trusted)?;
        let expected = Context::discover(&home, &cwd, trusted)?.block;
        let id = peer.new_session(&cwd, json!([])).await;
        peer.ask(3, &id).await;
        let mut ws = accept(&server).await;
        let req = request(&mut ws).await;
        let text = req["input"][1]["content"][0]["text"]
            .as_str()
            .expect("developer context");
        assert!(text.contains(".git in cwd or ancestors: present"));
        assert_eq!(
            text.split_once("</environment>").expect("environment").1,
            expected
                .split_once("</environment>")
                .expect("environment")
                .1
        );
        assert_eq!(text.contains("repo-policy"), trusted);
        assert_eq!(text.contains("a &amp; &lt;b&gt;"), trusted);
        assert!(!text.contains("secret-skill-body"));
        finish(&mut ws, "ok").await;
        assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    }
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn invalid_image_edit_never_reaches_the_model() -> anyhow::Result<()> {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    let dir = root.path().join("home/sessions").join(&sid);
    let path = dir.join("transcript.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    doc["items"]
        .as_array_mut()
        .expect("items")
        .push(json!({"role":"user","content":[
            {"type":"input_text","text":"sheet.jpg"},
            {"type":"input_image","image_url":"data:image/jpeg;base64,"}
        ]}));
    std::fs::write(&path, serde_json::to_vec(&doc)?)?;
    bash(&mut ws, "echo tool-result").await;
    let next = request(&mut ws).await.to_string();
    assert!(!next.contains("sheet.jpg") && !next.contains("data:image/jpeg;base64,"));
    assert!(
        next.contains("Invalid transcript image") && next.contains("tool-result"),
        "{next}"
    );
    finish(&mut ws, "recovered").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    for file in ["transcript.json", "last_good.json"] {
        assert!(!std::fs::read_to_string(dir.join(file))?.contains("sheet.jpg"));
    }
    peer.close().await;
    Ok(())
}

#[tokio::test]
async fn model_rejection_reports_status_without_echoing_provider_text() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let sid = peer.new_session(root.path(), json!([])).await;
    peer.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    send(&mut ws, json!({"type":"error","status":400,"error":{"code":"invalid_base64_image","message":"private-server-text"}})).await;
    let reply = peer.reply(3).await;
    let error = reply["error"]["message"].as_str().expect("error message");
    assert!(error.contains("400") && error.contains("image"), "{error}");
    assert!(!reply.to_string().contains("private-server-text"));
    peer.close().await;
}
