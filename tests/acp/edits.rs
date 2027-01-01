use super::*;

#[tokio::test]
async fn command_diffs_survive_later_changes_and_load() -> anyhow::Result<()> {
    let (root, server, mut client) = setup().await;
    let cwd = root.path().join("project");
    std::fs::create_dir(&cwd)?;
    client.init().await;
    let sid = client.new_session(&cwd, json!([])).await;
    client.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    for command in [
        "printf first > foo.md; echo created",
        "printf second > foo.md; head -c 3 /dev/zero > image.bin; printf '%0524289d' 0 > large.txt; exit 7",
        "rm foo.md",
    ] {
        edit(&mut ws, command, &["foo.md", "image.bin", "large.txt"]).await;
    }
    finish(&mut ws, "done").await;
    assert_eq!(client.reply(3).await["result"]["stopReason"], "end_turn");
    let live = std::mem::take(&mut client.updates);
    let starts: Vec<_> = live
        .iter()
        .filter(|u| u["sessionUpdate"] == "tool_call")
        .collect();
    let ends: Vec<_> = live
        .iter()
        .filter(|u| u["sessionUpdate"] == "tool_call_update" && !u["status"].is_null())
        .collect();
    assert_eq!(starts.len(), 3);
    assert_eq!(ends.len(), 3);
    for (start, end) in starts.iter().zip(&ends) {
        assert_eq!(start["toolCallId"], end["toolCallId"]);
    }
    assert_ne!(starts[0]["toolCallId"], starts[1]["toolCallId"]);
    // The editor sees the physical project path, not TMP's 8.3 alias. Only
    // resolve the directory: the final command already removed foo.md.
    let project = cwd.canonicalize()?;
    #[cfg(windows)]
    let project = {
        let path = project.to_str().expect("UTF-8 temporary directory");
        Path::new(path.strip_prefix(r"\\?\").unwrap_or(path))
    };
    let path = project.join("foo.md");
    let diff =
        |old: Value, new: &str| json!({"type":"diff","path":path,"oldText":old,"newText":new});
    assert_eq!(ends[0]["kind"], "edit", "{live:?}");
    assert_eq!(ends[0]["locations"], json!([{"path":path}]));
    assert!(
        ends[0]["content"][0]["content"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("created"))
    );
    assert_eq!(
        ends[0]["content"][1],
        json!({"type":"diff","path":path,"newText":"first"})
    );
    assert_eq!(ends[1]["status"], "failed");
    assert_eq!(ends[1]["rawOutput"]["exitCode"], 7, "{:?}", ends[1]);
    assert_eq!(ends[1]["kind"], "edit");
    assert_eq!(ends[1]["locations"].as_array().map(Vec::len), Some(3));
    assert_eq!(ends[1]["content"][1], diff(json!("first"), "second"));
    for idx in [2, 3] {
        assert!(
            ends[1]["content"][idx]["content"]["text"]
                .as_str()
                .is_some_and(|s| s.contains("Diff unavailable"))
        );
    }
    assert_eq!(ends[2]["kind"], "delete");
    assert_eq!(ends[2]["content"][1], diff(json!("second"), ""));
    assert!(!path.exists());
    assert!(!live.iter().any(|u| u["sessionUpdate"] == "notice"));
    client.close().await;
    std::fs::write(&path, "unrelated new content")?;
    let mut client = Peer::start(root.path(), &server);
    client.init().await;
    client
        .send(
            4,
            "session/load",
            json!({"sessionId":sid,"cwd":cwd,"mcpServers":[]}),
        )
        .await;
    assert!(client.reply(4).await.get("error").is_none());
    let loaded: Vec<_> = client
        .updates
        .iter()
        .filter(|u| u["sessionUpdate"] == "tool_call")
        .collect();
    assert_eq!(loaded.len(), ends.len());
    for (row, end) in loaded.iter().zip(ends) {
        for key in ["kind", "status", "locations", "content", "rawOutput"] {
            assert_eq!(row[key], end[key]);
        }
    }
    client.close().await;
    Ok(())
}

async fn edit(ws: &mut Ws, command: &str, paths: &[&str]) {
    let args =
        json!({"action":"eval","code":command,"description":"write changes", "editing":paths});
    send(
        ws,
        json!({"type":"response.completed","response":{
        "id":uuid::Uuid::new_v4().to_string(),"output":[{"type":"function_call","name":"bash",
        "call_id":uuid::Uuid::new_v4().to_string(),"arguments":args.to_string()}]}}),
    )
    .await;
    request(ws).await;
}

async fn notice(client: &mut Peer, sid: &str, title: &str, detail: &str) {
    let msg = client.read().await;
    assert_eq!(msg["method"], "session/update");
    assert_eq!(msg["params"]["sessionId"], sid);
    assert_eq!(
        msg["params"]["update"],
        json!({"sessionUpdate":"notice", "severity":"info", "title":title,"description":detail})
    );
}

#[tokio::test]
async fn peer_notices_are_negotiated_live_only_and_separate_from_local_edits() -> anyhow::Result<()>
{
    let (root, server, mut client) = setup().await;
    let cwd = root.path().join("project");
    std::fs::create_dir(&cwd)?;
    client
        .send(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{"session":{"notices":{}}}}),
        )
        .await;
    assert!(client.reply(1).await.get("error").is_none());
    let sid = client.new_session(&cwd, json!([])).await;
    let binding = json!({"cwd":cwd,"sessionId":sid,"mcpServers":[]});
    client.send(3, "session/resume", binding.clone()).await;
    assert!(client.reply(3).await.get("error").is_none());
    let mut other = Peer::start(root.path(), &server);
    other.init().await;
    let remote = other.new_session(&cwd, json!([])).await;
    let id = &remote[..8];
    other.ask(3, &remote).await;
    let mut b = accept(&server).await;
    request(&mut b).await;
    bash(
        &mut b,
        r#"printf 'Goal: extend codec' > "$FREEHANDS_SESSION/outbox.md""#,
    )
    .await;
    request(&mut b).await;
    notice(
        &mut client,
        &sid,
        &format!("Peer {id} updated outbox.md"),
        "Goal: extend codec",
    )
    .await;
    edit(&mut b, "printf confidential > peer.md", &["peer.md"]).await;
    edit(&mut b, "echo ok > second.txt", &["second.txt"]).await;
    finish(&mut b, "done").await;
    assert!(other.reply(3).await.get("error").is_none());
    notice(
        &mut client,
        &sid,
        &format!("Peer {id} edited 2 files"),
        "peer.md\nsecond.txt",
    )
    .await;

    client.ask(4, &sid).await;
    let mut a = accept(&server).await;
    request(&mut a).await;
    other.ask(4, &remote).await;
    request(&mut b).await;
    edit(&mut b, "printf updated > peer.md", &["peer.md"]).await;
    finish(&mut b, "done").await;
    assert!(other.reply(4).await.get("error").is_none());
    notice(
        &mut client,
        &sid,
        &format!("Peer {id} edited 1 file"),
        "peer.md",
    )
    .await;
    std::fs::write(cwd.join("external.md"), "private")?;
    edit(
        &mut a,
        "printf own > own.md; printf unrelated > unclaimed",
        &["own.md"],
    )
    .await;
    bash(
        &mut a,
        r#"printf 'my goal' > "$FREEHANDS_SESSION/outbox.md""#,
    )
    .await;
    request(&mut a).await;
    finish(&mut a, "ok").await;
    assert!(client.reply(4).await.get("error").is_none());
    let events: Vec<_> = client
        .updates
        .iter()
        .filter(|u| u["sessionUpdate"] == "notice")
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["description"], "external.md");
    let edits: Vec<_> = client
        .updates
        .iter()
        .filter(|u| u["kind"] == "edit")
        .collect();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["content"][1]["newText"], "own");
    assert_eq!(edits[0]["locations"].as_array().map(Vec::len), Some(1));
    assert!(
        edits[0]["locations"][0]["path"]
            .as_str()
            .is_some_and(|p| p.ends_with("own.md"))
    );
    client.updates.clear();
    client.send(5, "session/load", binding).await;
    assert!(client.reply(5).await.get("error").is_none());
    assert!(
        !client
            .updates
            .iter()
            .any(|u| u["sessionUpdate"] == "notice")
    );
    other
        .send(5, "session/close", json!({"sessionId":remote}))
        .await;
    assert!(other.reply(5).await.get("error").is_none());
    assert!(!other.updates.iter().any(|u| u["sessionUpdate"] == "notice"));
    other.close().await;
    client.close().await;
    Ok(())
}

#[tokio::test]
async fn ignored_writes_report_locations_without_content_on_completion_and_load()
-> anyhow::Result<()> {
    let (root, server, mut client) = setup().await;
    let cwd = root.path().join("project");
    std::fs::create_dir_all(cwd.join("target"))?;
    std::fs::create_dir(cwd.join(".idea"))?;
    std::fs::write(cwd.join(".gitignore"), "/target/\n.idea/\n")?;
    std::fs::write(cwd.join("target/report.txt"), "private preimage")?;
    client.init().await;
    let sid = client.new_session(&cwd, json!([])).await;
    client.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let req = request(&mut ws).await;
    assert!(req["tools"][0]["parameters"]["properties"]["editing"].is_object());
    edit(&mut ws, "echo updated >> target/report.txt; echo other > target/build.bin; echo layout > .idea/workspace.xml", &["target/report.txt"]).await;
    edit(&mut ws, "rm target/report.txt", &["target/report.txt"]).await;
    finish(&mut ws, "done").await;
    assert_eq!(client.reply(3).await["result"]["stopReason"], "end_turn");
    let live = std::mem::take(&mut client.updates);
    client
        .send(
            4,
            "session/load",
            json!({"cwd":cwd,"sessionId":sid,"mcpServers":[]}),
        )
        .await;
    assert!(client.reply(4).await.get("error").is_none());
    for updates in [&live, &client.updates] {
        let tools: Vec<_> = updates
            .iter()
            .filter(|u| u["status"] == "completed")
            .collect();
        assert_eq!(tools.len(), 2);
        for (tool, kind) in tools.iter().zip(["edit", "delete"]) {
            assert_eq!(tool["kind"], kind, "{tool}");
            let locations = tool["locations"].as_array().expect("file locations");
            assert_eq!(locations.len(), 1);
            assert!(
                locations[0]["path"]
                    .as_str()
                    .is_some_and(|p| Path::new(p).ends_with("target/report.txt"))
            );
            let content = tool["content"].as_array().expect("tool content");
            assert!(content.iter().all(|item| item["type"] != "diff"));
            assert!(content.iter().any(|item| {
                item["content"]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Ignored file"))
            }));
            assert!(!tool.to_string().contains("private preimage"));
        }
    }
    client.close().await;
    Ok(())
}

/// Read the child host's persisted records through the public session API, not
/// test-only JSON projections. A command can observe changes it doesn't own.
#[tokio::test]
async fn command_checkpoint_reopens_and_restores_only_the_declared_file() -> anyhow::Result<()> {
    use anyhow::Context;
    use freehands::session::{self, Mode, Session, journal, undo::Snapshots};
    let (root, server, mut client) = setup().await;
    let cwd = root.path().join("project");
    std::fs::create_dir(&cwd)?;
    std::fs::write(cwd.join("mine"), "before")?;
    client.init().await;
    let sid = client.new_session(&cwd, json!([])).await;
    client.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    edit(
        &mut ws,
        "printf after > mine; printf private > unrelated",
        &["mine"],
    )
    .await;
    finish(&mut ws, "done").await;
    assert_eq!(client.reply(3).await["result"]["stopReason"], "end_turn");
    client.close().await;

    let home = root.path().join("home");
    let meta = session::resolve(&home, &sid)?;
    let saved = Session::open(
        &home,
        &meta.cwd,
        Mode::Local,
        meta.model,
        meta.effort,
        Some(&sid),
    )?;
    let rows = std::fs::read_to_string(saved.dir.join("journal.jsonl"))?;
    let rows = rows
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let row = |role: &str| {
        rows.iter()
            .find(|v| v["role"] == role)
            .context("missing journal row")
    };
    assert_eq!(row("tool")?["edits"]["paths"], json!(["mine"]));
    let id = row("inline_diff")?["text"]
        .as_str()
        .context("inline diff id")?;
    let (summary, patch, actions) = journal::read_diff(&saved.dir, id)?;
    assert_eq!(summary, "Workspace");
    assert!(
        patch.contains("+after") && !patch.contains("private"),
        "{patch}"
    );
    assert_eq!(actions.len(), 1);
    let history = Snapshots::new(&saved)?;
    assert!(history.changes(false, "mine").await?.contains("+after"));
    actions["M mine"].apply(&saved).await?;
    assert_eq!(std::fs::read_to_string(cwd.join("mine"))?, "before");
    assert_eq!(std::fs::read_to_string(cwd.join("unrelated"))?, "private");
    Ok(())
}

// Exercise the real host rather than the in-process agent in protocol/responses.
// The request is our barrier: only the previous complete input is editable.
#[tokio::test]
async fn rejected_transcript_retries_without_repeating_the_tool() -> anyhow::Result<()> {
    for status in [400, 422] {
        let (root, server, mut client) = setup().await;
        client.init().await;
        let sid = client.new_session(root.path(), json!([])).await;
        let dir = root.path().join("home/sessions").join(&sid);
        let live = dir.join("transcript.json");
        let good = dir.join("last_good.json");
        client.ask(3, &sid).await;
        let mut ws = accept(&server).await;
        let first = request(&mut ws).await;
        std::fs::write(&live, r#"[{"role":"user","content":"bad edit"}]"#)?;
        bash(&mut ws, "echo once >> marker; echo completed").await;
        let edited = request(&mut ws).await;
        assert!(edited["previous_response_id"].is_null());
        let items = edited["input"].as_array().expect("edited input");
        assert_eq!(items[0], first["input"][0]);
        assert_eq!(items[1]["content"], "bad edit");
        assert_eq!(items[2]["type"], "function_call");
        assert_eq!(items[3]["type"], "function_call_output");
        assert_eq!(items[3]["call_id"], items[2]["call_id"]);
        assert!(
            items[3]["output"]
                .as_str()
                .expect("tool output")
                .contains("completed")
        );
        assert_eq!(
            items.last().expect("edit note")["content"][0]["text"],
            "Loaded edited transcript"
        );
        let fallback: Value = serde_json::from_slice(&std::fs::read(&good)?)?;
        assert_ne!(std::fs::read(&live)?, std::fs::read(&good)?);
        assert_eq!(fallback["items"][2]["call_id"], items[2]["call_id"]);
        send(
            &mut ws,
            json!({"type":"error","status":status,"error":{"message":"Invalid input"}}),
        )
        .await;
        let mut ws = accept(&server).await;
        let restored = request(&mut ws).await;
        let retry = restored["input"].as_array().expect("restored input");
        assert_eq!(
            &retry[..3],
            first["input"].as_array().expect("initial input")
        );
        assert_eq!(&retry[3..retry.len() - 1], &items[2..]);
        assert_eq!(
            retry.last().expect("warning")["content"][0]["text"],
            format!(
                "[harness] HTTP {status}: transcript edit rejected. Restored the unedited history with recent work."
            )
        );
        finish(&mut ws, "ok").await;
        assert_eq!(client.reply(3).await["result"]["stopReason"], "end_turn");
        assert_eq!(
            std::fs::read_to_string(root.path().join("marker"))?.trim(),
            "once"
        );
        assert_eq!(std::fs::read(&live)?, std::fs::read(&good)?);
        client.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn appended_transcript_image_follows_the_complete_batch() -> anyhow::Result<()> {
    let (root, server, mut client) = setup().await;
    client.init().await;
    let sid = client.new_session(root.path(), json!([])).await;
    let dir = root.path().join("home/sessions").join(&sid);
    let live = dir.join("transcript.json");
    let good = dir.join("last_good.json");
    client.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    let image = json!({"type":"message","role":"user","content":[
        {"type":"input_text","text":"IMG-1"},
        {"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="}
    ]});
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&live)?)?;
    doc["items"]
        .as_array_mut()
        .expect("saved input")
        .push(image.clone());
    std::fs::write(&live, serde_json::to_vec(&doc)?)?;
    let args = json!({"action":"eval","code":"echo completed","description":"example"});
    send(
        &mut ws,
        json!({"type":"response.completed","response":{"id":"parent","output":[
            {"type":"reasoning","encrypted_content":"opaque"},
            {"type":"function_call","name":"bash","call_id":"a","arguments":args.to_string()}
        ]}}),
    )
    .await;
    let edited = request(&mut ws).await;
    assert!(edited["previous_response_id"].is_null());
    let input = edited["input"].as_array().expect("full history");
    assert_eq!(
        &input[..3],
        first["input"].as_array().expect("initial input")
    );
    assert_eq!(input[3]["encrypted_content"], "opaque");
    assert_eq!(input[4]["type"], "function_call");
    assert_eq!(input[5]["type"], "function_call_output");
    assert_eq!(input[input.len() - 2], image);
    let fallback: Value = serde_json::from_slice(&std::fs::read(&good)?)?;
    assert_eq!(fallback["items"][4]["call_id"], "a");
    assert!(
        !fallback["items"]
            .as_array()
            .expect("recovery")
            .contains(&image)
    );
    finish(&mut ws, "done").await;
    assert_eq!(client.reply(3).await["result"]["stopReason"], "end_turn");
    assert_eq!(std::fs::read(&live)?, std::fs::read(&good)?);
    client.close().await;
    Ok(())
}
