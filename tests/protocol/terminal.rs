//! Exercise the real TUI on its own PTY (ConPTY on Windows), never the test runner's console.
use super::pty::{Terminal, start_terminal};
use super::*;
use std::{fs, path::Path};

// Run this test executable again *inside* Bash. CREATE_NO_WINDOW can give a
// program a private console, so check for the TUI's PID, not just a handle.
#[cfg(windows)]
fn probe_console(pid: u32) {
    let mut pids = [0; 128];
    // SAFETY: pids supplies the specified number of writable DWORDs.
    let n = unsafe {
        windows_sys::Win32::System::Console::GetConsoleProcessList(
            pids.as_mut_ptr(),
            pids.len() as u32,
        )
    };
    assert!(
        (n as usize) <= pids.len(),
        "unexpectedly large console group"
    );
    assert!(
        !pids[..n as usize].contains(&pid),
        "Bash shares the TUI console"
    );
    fs::write("isolated", "").expect("failed to write isolation marker");
}

async fn connect(server: &TcpListener) -> anyhow::Result<Socket> {
    let (stream, _) = server.accept().await?;
    Ok(accept_async(stream).await?)
}

async fn blocked_tool(ws: &mut Socket, id: &str, command: &str) -> anyhow::Result<TcpStream> {
    let (code, listener) = barrier::command(command).await?;
    run_tool(ws, id, &code).await;
    Ok(listener.accept().await?.0)
}

async fn run_tool(ws: &mut Socket, id: &str, command: &str) {
    let mut args =
        json!({"action":"eval","code": command, "description": "Check terminal isolation"});
    if id == "edit" {
        args["editing"] = json!(["keep.txt", "added.txt"]);
    }
    if id == "wt" {
        args["editing"] = json!(["proof"]);
    }
    let output = json!([{"type":"function_call", "name":"bash", "call_id":id, "arguments":args.to_string()}]);
    send(ws, done(id, output)).await;
}

#[tokio::test]
async fn typing_during_tools_preserves_the_draft() -> anyhow::Result<()> {
    #[cfg(windows)]
    if let Ok(pid) = std::env::var("FREEHANDS_TEST_TUI_PID") {
        probe_console(pid.parse()?);
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("run\r");
    let mut ws = connect(&server).await?;
    assert_eq!(
        self_history(&recv(&mut ws).await)[1]["content"][0]["text"],
        "run"
    );
    #[cfg(windows)]
    let probe = format!(
        r#"FREEHANDS_TEST_TUI_PID={} "$FREEHANDS_TEST_PROBE" --exact terminal::typing_during_tools_preserves_the_draft"#,
        term.child
            .process_id()
            .expect("TUI child should have a process ID")
    );
    #[cfg(unix)]
    let probe = "if ! { : </dev/tty; } 2>/dev/null; then : >isolated; fi";
    let command = format!(
        r#"{probe}
printf 'uncollapsed-probe'; printf '\033[6n\033[?1003h'; printf '\033[?1006h' >&2"#
    );
    term.until("Thinking | ").await;
    let barrier = blocked_tool(&mut ws, "run", &command).await?;
    let folder = dir
        .path()
        .file_name()
        .expect("workspace folder")
        .to_string_lossy();
    // Only tab titles use this separator. Wait for a second spinner frame
    // while the command is blocked and nothing else is changing on screen.
    for _ in 0..2 {
        term.until(&format!("Check terminal isolation | {folder}"))
            .await;
    }
    term.type_keys("literal [12;34R ");
    term.type_keys("\x1b[<64;5;6M\x1b[<65;5;6M\x1b[200~[200~\x1b[201~");
    // Assert on the chat frame rather than matching an OSC title. The CPU
    // meters can truncate the title. Its prefix must occur only in the cell.
    term.type_keys("draftZ");
    term.until_visible("draftZ").await;
    let frame = term.screen();
    assert!(frame.contains("▸ Bash"), "{frame}");
    assert_eq!(frame.matches("Check terminal").count(), 1, "{frame}");
    assert!(!frame.contains("uncollapsed-probe"), "{frame}");
    // F4 during a running command must neither send the filter nor drop
    // the draft. SS3 S is the xterm F4 sequence.
    term.type_keys("\x1bOS");
    term.until("Search").await;
    term.type_keys("impossible");
    term.until("No match").await;
    term.type_keys("\x1b");
    term.until("draftZ").await;
    drop(barrier);
    let next = recv(&mut ws).await;
    let result = next["input"]
        .as_array()
        .expect("next input should be an array")
        .iter()
        .find(|v| v["type"] == "function_call_output")
        .expect("next input should include function_call_output");
    assert!(
        dir.path().join("isolated").exists(),
        "Tool attached to terminal: {result:?}"
    );
    assert!(
        result["output"]
            .as_str()
            .expect("tool output should be a string")
            .contains("\x1b[6n\x1b[?1003h\x1b[?1006h")
    );
    send(&mut ws, done("end", say("finished"))).await;
    term.until("finished").await;
    term.type_keys(" ok\r");
    let second = recv(&mut ws).await;
    let last = second["input"]
        .as_array()
        .expect("second input should be an array")
        .last()
        .expect("second input should not be empty");
    assert_eq!(last["content"][0]["text"], "literal [12;34R [200~draftZ ok");
    // Interrupt a second, running command, then submit the draft via a fresh
    // connection. No prior terminal report or stale input may appear in it.
    let _blocked = blocked_tool(&mut ws, "cancel", "").await?;
    term.type_keys("retained\x03");
    term.until("Interrupted").await;
    term.type_keys(" text\r");
    let mut ws = connect(&server).await?;
    let resumed = recv(&mut ws).await;
    let last = resumed["input"]
        .as_array()
        .expect("resumed input should be an array")
        .last()
        .expect("resumed input should not be empty");
    assert_eq!(last["content"][0]["text"], "retained text");
    send(&mut ws, done("answer", say("complete"))).await;
    term.until("complete").await;
    term.type_keys("/copy\r");
    term.until("Enter copy").await;
    term.type_keys("\x1b");
    term.until("context").await;
    term.type_keys("/quit\r");
    #[cfg(unix)]
    term.until("\x1b[?2004l").await;
    wait_for_exit(term).await
}

#[cfg(windows)]
async fn wait_for_exit(term: Terminal) -> anyhow::Result<()> {
    // ConPTY can deliver the terminal restore error after process exit.
    // Drain it after closing the pseudoconsole, not just the visible screen.
    term.exit_output().await.map(|_| ())
}

#[cfg(not(windows))]
async fn wait_for_exit(mut term: Terminal) -> anyhow::Result<()> {
    let status = term.child.wait()?;
    anyhow::ensure!(status.success(), "{status:?}");
    Ok(())
}

async fn launch(dir: &Path, home: &Path) -> anyhow::Result<(TcpListener, Terminal)> {
    let (server, mut term) = start_terminal(dir, home, false).await?;
    term.skip_project().await;
    Ok((server, term))
}

#[tokio::test]
async fn inline_image_opens_at_fit_and_closes_back_to_the_draft() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    // Different luminance in the two halves guarantees a visible upper
    // half-block, even in terminals that encode flat fills with spaces.
    fs::write(
        dir.path().join("plot.svg"),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="960" height="20"><rect width="960" height="10" fill="#ffffff"/><rect y="10" width="960" height="10" fill="#000000"/></svg>"##,
    )?;
    let (server, mut term) = start_terminal(dir.path(), home.path(), false).await?;
    term.until("Trust this folder").await;
    term.type_keys("y");
    // The composer placeholder also appears on the inert startup frame.
    term.until_visible("Freehands  v").await;
    term.type_keys("plot\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    send(&mut ws, done("response", say("![Plot](plot.svg)"))).await;
    term.until_visible("▀▀▀").await;
    term.type_keys("hold draft");
    term.until_visible("hold draft").await;
    term.click_label("▀▀▀");
    term.until_visible("Fit 104%").await;
    term.until_gone("hold draft").await;
    term.click_label("[100%]");
    term.until_visible("[-] 100%").await;
    term.type_keys("+");
    term.until_visible("125%").await;
    term.type_keys("_");
    term.until_visible("[-] 100%").await;
    term.type_keys("=");
    term.until_visible("125%").await;
    term.type_keys("1");
    term.until_visible("[-] 100%").await;
    term.type_keys("0");
    term.until_visible("Fit 104%").await;
    term.type_keys("\x1b");
    term.until_visible("hold draft").await;
    term.type_keys("\x11");
    wait_for_exit(term).await
}

#[tokio::test]
async fn viewer_links_keep_chat_draft_and_follow_relative_documents() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let docs = dir.path().join("docs");
    fs::create_dir(&docs)?;
    fs::write(
        docs.join("my guide.md"),
        format!(
            "# Heading\n\n[NextPage](next.md)\n\n{}Last line",
            "Text\n\n".repeat(80)
        ),
    )?;
    fs::write(docs.join("next.md"), "**Followed link**")?;
    let (server, mut term) = start_terminal(dir.path(), home.path(), false).await?;
    term.until("Trust this folder").await;
    term.type_keys("y");
    // The composer placeholder also appears on the inert startup frame.
    term.until_visible("Freehands  v").await;
    term.type_keys("explain\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    let reply = "See [Guide](docs/my%20guide.md#heading)";
    send(&mut ws, done("response", say(reply))).await;
    term.until("Guide").await;
    term.type_keys("unsent draft");
    term.until("unsent draft").await;
    term.click_label("Guide");
    term.until("NextPage").await;
    term.until_gone("unsent draft").await;
    assert!(!term.screen().contains("# Heading"));
    assert!(!term.screen().contains("Last line"));
    term.type_keys("\x1b[F");
    term.until("Last line").await;
    term.type_keys("\x1b[H");
    term.until("NextPage").await;
    term.click_label("NextPage");
    term.until("Followed link").await;
    assert!(!term.screen().contains("**Followed"));
    term.type_keys("\x1b");
    term.until("unsent draft").await;
    term.type_keys("\x11");
    wait_for_exit(term).await
}

#[tokio::test]
async fn ctrl_g_prioritizes_a_rejected_steer_without_draining_enter_followups() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("start\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    send(
        &mut ws,
        json!({"type":"response.created","response":{"id":"r1"}}),
    )
    .await;
    #[cfg(unix)]
    term.until("Steer      Ctrl+G").await;
    #[cfg(windows)]
    term.until("Steer      Ctrl+Enter").await;
    term.type_keys("later\r");
    term.until("queued").await;
    term.type_keys("priority\x07");
    assert_eq!(
        recv(&mut ws).await,
        json!({"type":"response.steer", "previous_response_id":"r1", "input":"priority"})
    );
    let steer = json!({"id":"s1", "previous_response_id":"r1"});
    send(
        &mut ws,
        json!({"type":"response.steer.accepted","steer":steer}),
    )
    .await;
    send(&mut ws, done("r1", tool())).await;
    send(&mut ws, json!({"type":"response.steer.failed","steer":steer,"error":{"code":"successor_creation_failed"}})).await;
    let next = recv(&mut ws).await;
    let messages = self_history(&next)
        .iter()
        .filter(|v| v["role"] == "user")
        .map(|v| &v["content"][0]["text"])
        .collect::<Vec<_>>();
    assert_eq!(messages, ["start", "priority"]);
    send(&mut ws, done("r2", say("first done"))).await;
    let followup = recv(&mut ws).await;
    assert_eq!(
        followup["input"]
            .as_array()
            .and_then(|v| v.last())
            .expect("followup")["content"][0]["text"],
        "later"
    );
    send(&mut ws, done("r3", say("all done"))).await;
    term.until("all done").await;
    Ok(())
}

async fn model_request(server: &TcpListener) -> anyhow::Result<TcpStream> {
    use tokio::io::AsyncBufReadExt;
    let (mut socket, _) = server.accept().await?;
    let mut head = tokio::io::BufReader::new(&mut socket).lines();
    assert_eq!(
        head.next_line().await?.as_deref(),
        Some("GET /v1/models HTTP/1.1")
    );
    let mut authenticated = false;
    loop {
        let line = head.next_line().await?.expect("complete discovery headers");
        if line.is_empty() {
            break;
        }
        authenticated |= line.eq_ignore_ascii_case("authorization: Bearer test-key");
    }
    assert!(authenticated);
    Ok(socket)
}

#[tokio::test]
async fn model_picker_filters_in_flight_and_reuses_results() -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt;
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("/model\r");
    let mut socket = model_request(&server).await?;
    term.type_keys("fixture-");
    term.until_visible("/model fixture-").await;
    let body = r#"{"models":[{"id":"fixture-hidden","visibility":"hide"},{"slug":"fixture-listed","visibility":"list"},"other-model"]}"#;
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await?;
    drop(socket);
    term.until_visible("fixture-listed").await;
    assert!(!term.screen().contains("fixture-hidden"));
    assert!(!term.screen().contains("other-model"));
    term.type_keys("\r");
    term.until_visible("Set model to fixture-listed").await;
    term.type_keys("/model\r");
    term.until_visible("other-model").await;
    term.type_keys("other\r");
    term.until_visible("Set model to other-model").await;
    term.type_keys("check selection\r");
    let mut ws = connect(&server).await?;
    assert_eq!(recv(&mut ws).await["model"], "other-model");
    send(&mut ws, done("r1", say("correct model"))).await;
    term.until_visible("Worked for").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await
}

#[tokio::test]
async fn model_picker_can_quit_while_discovery_is_pending() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("/model\r");
    let _socket = model_request(&server).await?;
    term.until_visible("Current model").await;
    term.type_keys("\x11"); // Ctrl+Q
    wait_for_exit(term).await
}

#[tokio::test]
async fn switch_session_code_mode() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("/code starlark\r");
    term.until("live bindings reset").await;
    term.type_keys("switch test\r");
    let mut ws = connect(&server).await?;
    let request = recv(&mut ws).await;
    assert_eq!(request["tools"][0]["name"], "starlark");
    assert!(self_history(&request).iter().any(|item| {
        item["role"] == "developer"
            && item
                .to_string()
                .contains("Code mode changed from bash to starlark")
    }));
    term.type_keys("/code bash\r");
    term.until("Command unavailable during a turn").await;
    send(&mut ws, done("end", say("done"))).await;
    term.until("Worked for").await;
    let sessions = freehands::session::browse(home.path(), None)?;
    assert_eq!(
        sessions[0].code_mode.expect("saved mode").name(),
        "starlark"
    );
    Ok(())
}

#[tokio::test]
async fn fullscreen_inspectors_return_to_chat() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (_server, mut term) = launch(dir.path(), home.path()).await?;
    for (command, marker) in [
        ("context", "Instructions · read only"),
        ("code", "Bash · Code history"),
        ("edits", "Edits"),
        ("trace", "requests"),
        ("processes", "Processes"),
        ("subprocesses", "Processes"),
        ("peers", "Locks & edits"),
        ("outbox", "All participants"),
    ] {
        term.type_keys(&format!("/{command}\r"));
        term.until(marker).await;
        term.type_keys("\x1b");
        term.until("Ask anything").await;
    }
    Ok(())
}

#[tokio::test]
async fn busy_inspector_keeps_streaming_and_unlocks_after_the_turn() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "ocaml"]).await?;
    term.skip_project().await;
    term.type_keys("inspect while working\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    term.type_keys("/context\r");
    term.until_visible("Read only during turn").await;
    term.type_keys("\x1b");
    term.until_gone("Read only during turn").await;
    term.until_visible("Thinking").await;
    term.type_keys("/code\r");
    term.until("Read only during turn").await;
    let args = json!({"action":"eval","code":"let visible_in_browser = 42;;"});
    send(&mut ws, done("eval", json!([{"type":"function_call", "name":"ocaml", "call_id":"cell", "arguments":args.to_string()}]))).await;
    recv(&mut ws).await;
    term.until("visible_in_browser").await;
    send(&mut ws, done("end", say("answer behind inspector"))).await;
    term.until("Run cell").await;
    term.type_keys("\x1b");
    term.until("answer behind inspector").await;
    Ok(())
}

#[tokio::test]
async fn busy_inspector_commands_stay_local_and_retain_blocked_drafts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("keep working\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    term.type_keys("/usage\r");
    term.until("Context:").await;
    term.type_keys("/help\r");
    // The completion popup already shows the command description. Wait for
    // the submitted help sheet so the next command cannot join the same paste.
    term.until("Esc Cancel  Ctrl+C Stop").await;
    for (name, marker) in [
        ("peers", "Locks & edits"),
        ("trace", "requests"),
        ("edits", "Edits"),
    ] {
        term.type_keys(&format!("/{name}\r"));
        term.until_visible(marker).await;
        term.type_keys("\x1b");
        // A read may stop halfway through drawing the inspector, leaving
        // the *old* Thinking row below its header. Observe the exit first.
        term.until_gone(marker).await;
        term.until_visible("Thinking").await;
    }
    term.type_keys("/undo\r");
    term.until("Command unavailable during a turn").await;
    send(&mut ws, done("end", say("local commands done"))).await;
    term.until("Worked for").await;
    Ok(())
}

#[tokio::test]
async fn busy_inspector_ctrl_c_interrupts_instead_of_copying() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("wait for interruption\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    term.type_keys("/processes\r");
    term.until("Ctrl+C interrupt").await;
    term.type_keys("\x03");
    term.until("Ctrl+C twice to quit").await;
    Ok(())
}

#[tokio::test]
async fn live_inspector_completes_and_checks_drafts_in_the_tui() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (_server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "ocaml"]).await?;
    term.skip_project().await;
    term.type_keys("/code\r");
    term.until("Run cell").await;
    term.type_keys("List.ma");
    term.until("List.map").await;
    term.type_keys("\t");
    term.until("Incomplete phrase").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    Ok(())
}

#[tokio::test]
async fn peer_inspector_keeps_plans_and_edits_while_closed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("edit files\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    run_tool(
        &mut ws,
        "edit",
        r#"printf 'First plan' > "$FREEHANDS_SESSION/outbox.md"; printf changed >keep.txt"#,
    )
    .await;
    recv(&mut ws).await;
    assert!(dir.path().join("keep.txt").exists());
    run_tool(
        &mut ws,
        "publish",
        r#"printf 'Second plan' > "$FREEHANDS_SESSION/outbox.md""#,
    )
    .await;
    recv(&mut ws).await;
    send(&mut ws, done("end", say("Done"))).await;
    term.until("Worked for").await;
    term.type_keys("/peers\r");
    term.until("Outbox  1/2").await;
    term.type_keys("\t\x1b[B");
    term.until("Outbox  2/2").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/outbox\r");
    term.until("Edited keep.txt").await;
    Ok(())
}

#[tokio::test]
async fn triple_ctrl_c_prints_resume_command_for_interrupted_session() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("remember this turn\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    let rows = freehands::session::browse(home.path(), None)?;
    assert_eq!(rows.len(), 1);
    let prefix = &rows[0].id[..8];
    term.type_keys("\x03");
    term.until("Ctrl+C twice to quit").await;
    term.type_keys("\x03");
    term.until("Press Ctrl+C again").await;
    term.type_keys("\x03");
    term.until(&format!(
        "Session saved · freehands --resume {prefix} (or freehands -c for the latest here)"
    ))
    .await;
    assert_eq!(
        freehands::session::resolve(home.path(), prefix)?.id,
        rows[0].id
    );
    Ok(())
}

#[tokio::test]
async fn terminals_discover_each_other_by_default_before_the_first_prompt() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (_server_a, mut a) = launch(dir.path(), home.path()).await?;
    // The first terminal already saved the folder trust decision.
    let (_server_b, mut b) = start_terminal(dir.path(), home.path(), false).await?;
    b.until("Untrusted folder").await;
    for term in [&mut a, &mut b] {
        term.type_keys("\x1bOQ"); // F2
        term.until("(1/1)").await;
    }
    let list = freehands::peer::run(home.path(), dir.path(), freehands::peer::Command::List)?;
    assert_eq!(serde_json::from_str::<Vec<Value>>(&list)?.len(), 2);
    a.type_keys("/quit\r");
    // Raw PTY output skips unchanged cells: an `e` in the previous peer
    // ID can split "No live peers" with a cursor move after the `p`.
    b.until("No live p").await;
    // The view can observe departure before the old IPC node disappears.
    // Don't ask that node for a snapshot while its endpoint is closing.
    wait_for_exit(a).await?;
    let list = freehands::peer::run(home.path(), dir.path(), freehands::peer::Command::List)?;
    assert_eq!(serde_json::from_str::<Vec<Value>>(&list)?.len(), 1);
    b.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn live_workspace_preview_updates_before_a_blocked_command_finishes() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("keep.txt"), "original\n")?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("edit files\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    // Neither filename appears verbatim in the source. The second write
    // happens only after observing the first comparison on the actual PTY.
    let hold = blocked_tool(&mut ws, "edit", "printf changed >keep'.'txt").await?;
    term.until_visible("keep.txt").await;
    fs::write(dir.path().join("added.txt"), "new\n")?;
    term.until_visible("added.txt").await;
    drop(hold);
    recv(&mut ws).await;
    send(&mut ws, done("ready", say("Finished edits"))).await;
    term.until_visible("Worked for").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await
}

#[tokio::test]
async fn checkpoint_gates_commands_and_undo_confirms_before_overwrite_and_put_back()
-> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let keep = dir.path().join("keep.txt");
    let added = dir.path().join("added.txt");
    fs::write(&keep, "original")?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    // Hold the same private lock a second Freehands process would take.
    let root = dir.path().canonicalize()?;
    let root = root
        .to_str()
        .expect("canonical temp dir should be valid UTF-8")
        .trim_start_matches(r"\\?\");
    let key = format!("{:x}", Sha256::digest(root.as_bytes()));
    let store = home.path().join("snapshots").join(format!(
        "{}-{}",
        dir.path()
            .file_name()
            .expect("temp dir should have a file name")
            .to_str()
            .expect("temp dir file name should be valid UTF-8"),
        &key[..16]
    ));
    fs::create_dir_all(&store)?;
    let lock = fs::File::create(store.join("freehand.lock"))?;
    lock.lock()?;
    term.type_keys("edit files\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    run_tool(
        &mut ws,
        "edit",
        "printf changed >keep.txt; printf new >added.txt",
    )
    .await;
    // The local transcript publishes the pending tool before waiting for
    // the snapshot. Make sure the request arrived while the lock is held.
    let sessions = freehands::session::browse(home.path(), None)?;
    assert_eq!(sessions.len(), 1);
    let session = home.path().join("sessions").join(&sessions[0].id);
    wait_for_file(&session.join("pending.json")).await?;
    assert_eq!(fs::read_to_string(&keep)?, "original");
    assert!(!added.exists());
    drop(lock);
    recv(&mut ws).await;
    assert!(added.is_file());
    send(&mut ws, done("changed", say("Finished edits"))).await;
    term.until("Worked for").await;
    term.type_keys("/undo\r");
    term.until("Undo these changes?").await;
    term.type_keys("\r");
    term.until("Kept.").await;
    assert_eq!(fs::read_to_string(&keep)?, "changed");
    assert!(added.exists());
    fs::write(&keep, "mine")?;
    term.type_keys("/undo\r");
    term.until("Undo these changes?").await;
    term.type_keys("\x1b[B\r");
    term.until("Overwrite").await;
    term.type_keys("\r");
    term.until("Kept later edits.").await;
    assert_eq!(fs::read_to_string(&keep)?, "mine");
    assert!(added.exists());
    term.type_keys("/undo\r");
    term.until("Undo these changes?").await;
    term.type_keys("\x1b[B\r");
    term.until("Overwrite").await;
    term.type_keys("\x1b[B\r");
    term.until("Undone:").await;
    assert_eq!(fs::read_to_string(&keep)?, "original");
    assert!(!added.exists());
    term.type_keys("/undo\r");
    term.until("Put back your").await;
    term.type_keys("\x1b[B\r");
    term.until("Put back 1 file.").await;
    assert_eq!(fs::read_to_string(&keep)?, "mine");
    assert!(!added.exists());
    term.type_keys("what now?\r");
    let request = recv(&mut ws).await;
    for text in [
        "the user undid the file changes",
        "put back their own changes to these files: keep.txt",
    ] {
        assert!(
            request["input"]
                .as_array()
                .expect("request input should be an array")
                .iter()
                .any(|i| {
                    i["role"] == "developer"
                        && i["content"][0]["text"]
                            .as_str()
                            .is_some_and(|s| s.contains(text))
                })
        );
    }
    send(&mut ws, done("end", say("Noted"))).await;
    term.until("Noted").await;
    term.type_keys("/quit\r");
    Ok(())
}

// ui/chat/view/tests/resume.rs, through the actual terminal and patch files.
// Seed the session with Rust and use its reader to verify the revised handle.
#[tokio::test]
async fn resumed_file_actions_preserve_revised_diff_across_restart() -> anyhow::Result<()> {
    use freehands::session::{Mode, Session, journal, undo::Snapshots};
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    init_worktree_repo(root.path())?;
    let file = root.path().join("a file.txt");
    let mut s = Session::open(
        home.path(),
        root.path(),
        Mode::Local,
        "gpt-5.4".into(),
        "low".into(),
        None,
    )?;
    s.journal("user", "edit this file").await?;
    s.save().await?;
    let dir = s.dir.clone();
    let id = s.meta.id.clone();
    fs::write(&file, "first\n")?;
    let turn = Snapshots::new(&s)?.checkpoint("change").await?;
    fs::write(&file, "middle\n")?;
    let middle = turn.boundary().await?;
    fs::write(&file, "last\nextra\n")?;
    for (role, diff) in [
        ("inline_diff", turn.command(&middle, false).await?),
        ("diff", turn.finish().await?),
    ] {
        journal::record_diff(role, &s, "Changes".into(), diff.text, diff.actions).await?;
    }
    drop(turn);
    drop(s);
    let args = ["--resume", &id];
    let (_server, mut term) = super::pty::launch_terminal(root.path(), home.path(), &args).await?;
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("Resumed").await;
    term.until_visible("Undo").await;
    term.click_label("Undo");
    term.until("Undo command change?").await;
    term.type_keys("\r");
    term.until_gone("Undo command change?").await;
    // The dialog can disappear partway through a fragmented repaint.
    // Wait for its replacement, not just for the old label to vanish.
    term.until_visible("Resumed").await;
    assert_eq!(
        fs::read_to_string(&file)?.replace('\r', ""),
        "last\nextra\n"
    );
    term.until_visible("Undo").await;
    term.click_label("Undo");
    term.until("Undo command change?").await;
    term.type_keys("\x1b[C\r");
    term.until("File change undone").await;
    assert_eq!(fs::read_to_string(&file)?.replace('\r', ""), "middle\n");
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    let rows = fs::read_to_string(dir.join("journal.jsonl"))?;
    let row: serde_json::Value = serde_json::from_str(rows.lines().last().expect("journal"))?;
    assert_eq!(row["role"], "revised_diff");
    let (event, patch, actions) = journal::read_diff(&dir, row["text"].as_str().expect("patch"))?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&event)?["command"],
        middle
    );
    assert!(patch.contains("+middle") && !patch.contains("+extra"));
    assert_eq!(actions["M a file.txt"].path, "a file.txt");
    let (_server, mut term) = super::pty::launch_terminal(root.path(), home.path(), &args).await?;
    term.until("Resumed").await;
    term.until_visible("Undo").await;
    term.click_label("Undo");
    term.until("Undo turn change?").await;
    term.type_keys("\x1b[C\r");
    term.until("File change undone").await;
    assert_eq!(fs::read_to_string(&file)?.replace('\r', ""), "first\n");
    term.type_keys("/quit\r");
    wait_for_exit(term).await
}

#[tokio::test]
async fn resume_browser_manages_other_folders_without_inheriting_trust() -> anyhow::Result<()> {
    // Use single words: Ratatui can emit cursor moves instead of spaces on a partial redraw.
    // Match the TUI's current_dir() when seeding sessions. macOS TMPDIR can
    // start with /var while the child sees /private/var. Discovery and trust
    // deliberately key on the exact cwd, not a potentially mutable alias.
    let temp = std::env::temp_dir();
    #[cfg(unix)]
    let temp = temp.canonicalize()?;
    let here = tempfile::tempdir_in(&temp)?;
    let there = tempfile::tempdir_in(&temp)?;
    let home = tempfile::tempdir()?;
    let home = home.path();
    let mut ids = Vec::new();
    for (dir, title) in [
        (here.path(), "Initial session"),
        (there.path(), "Second workspace"),
    ] {
        // A parent of the OS temporary directory may itself be a checkout.
        fs::create_dir(dir.join(".git"))?;
        let mut s = Session::open(home, dir, Mode::Local, "model".into(), "low".into(), None)?;
        s.journal("user", title).await?;
        s.save().await?;
        ids.push(s.meta.id.clone());
    }
    let (_server, mut term) = start_terminal(here.path(), home, true).await?;
    term.until("Initial").await;
    term.type_keys("\r");
    term.until("Trust this folder").await;
    term.type_keys("y");
    term.until("Resumed").await;
    term.type_keys("/rename Orchid\r");
    term.until("Renamed:").await;
    assert_eq!(freehands::session::resolve(home, &ids[0])?.title, "Orchid");
    term.type_keys("/resume\r");
    term.until("back").await;
    term.type_keys("\x01"); // Ctrl+A
    term.until("Second").await;
    term.type_keys("\x12"); // Ctrl+R
    term.until("save").await;
    term.type_keys("Fresh title\r");
    term.until("Ctrl+D").await;
    assert_eq!(
        freehands::session::resolve(home, &ids[1])?.title,
        "Fresh title"
    );
    term.type_keys("\x04");
    term.until("session?").await;
    term.type_keys("\r"); // default No
    term.type_keys("fresh\r");
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("folder:").await;
    assert_eq!(
        freehands::workspace::trust(home, there.path())?,
        Some(false)
    );
    assert_eq!(freehands::workspace::trust(home, here.path())?, Some(true));
    term.type_keys("/export history.md\r");
    term.until("Saved").await;
    assert!(fs::read_to_string(there.path().join("history.md"))?.contains("Second workspace"));
    // A slash command belongs to the session that accepted it, including
    // /resume itself. Picker keystrokes are not slash commands.
    let commands = |id: &str| -> anyhow::Result<Vec<Value>> {
        let log = fs::read_to_string(home.join("sessions").join(id).join("events.jsonl"))?;
        let mut commands = Vec::new();
        for line in log.lines() {
            let event: Value = serde_json::from_str(line)?;
            if event["kind"] == "slash_command" {
                commands.push(event["data"].clone());
            }
        }
        Ok(commands)
    };
    assert_eq!(
        commands(&ids[0])?,
        [
            json!({"name": "rename", "args": "Orchid"}),
            json!({"name": "resume", "args": ""}),
        ]
    );
    assert_eq!(
        commands(&ids[1])?,
        [json!({"name": "export", "args": "history.md"})]
    );
    term.type_keys("/resume\r");
    term.until("back").await;
    term.type_keys("\x01");
    term.until("Orchid").await;
    term.type_keys("\x04");
    term.until("session?").await;
    term.type_keys("\t\r");
    term.until("Moved").await;
    assert!(
        home.join("trash")
            .join(&ids[0])
            .join("session.json")
            .is_file()
    );
    Ok(())
}

#[tokio::test]
async fn branch_footer_updates_while_model_command_is_still_running() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let repo = tempfile::tempdir()?;
    init_worktree_repo(repo.path())?;
    let (server, mut term) = launch(repo.path(), home.path()).await?;
    term.type_keys("switch branches\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    // Split the name so the echoed command cannot satisfy the footer assertion.
    let barrier = blocked_tool(&mut ws, "switch", "git checkout -qb live'branch'").await?;
    term.until(" · livebranch").await;
    drop(barrier);
    recv(&mut ws).await;
    send(&mut ws, done("end", say("done"))).await;
    term.until("Worked for").await;
    // Git replaces HEAD atomically. Subsequent external changes must also wake idle chat.
    git(repo.path(), &["checkout", "-q", "--detach"])?;
    term.until(" · detached").await;
    git(repo.path(), &["checkout", "-q", "trunk"])?;
    term.until(" · trunk").await;
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn worktree_branch_footer_follows_the_linked_head_then_returns() -> anyhow::Result<()> {
    use freehands::workspace::worktree::Layout;
    let home = tempfile::tempdir()?;
    let repo = tempfile::tempdir()?;
    init_worktree_repo(repo.path())?;
    let layout = Layout::discover(repo.path())?;
    let (_server, mut term) = launch(&layout.main, home.path()).await?;
    term.type_keys("/worktree initial\r");
    term.until("wt: initial").await;
    let linked = layout
        .branches()?
        .into_iter()
        .find(|(_, b)| b == "initial")
        .expect("linked checkout")
        .0;
    git(&linked, &["checkout", "-qb", "alternate"])?;
    term.until("wt: alternate").await;
    term.type_keys("/worktree finish\r");
    term.until("Merged alternate into trunk").await;
    assert!(!linked.exists());
    git(&layout.main, &["checkout", "-qb", "backhome"])?;
    term.until(" · backhome").await;
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn worktree_slash_migration_and_return_in_real_terminal() -> anyhow::Result<()> {
    use freehands::workspace::worktree::Layout;
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let repo = root.path();
    init_worktree_repo(repo)?;
    let (server, mut term) = launch(repo, home.path()).await?;
    fs::write(repo.join("pending"), "pre-session")?;
    term.type_keys("/worktree feat/terminal\r");
    term.until("Pre-session").await;
    term.type_keys("2");
    term.until("Moved").await;
    let layout = Layout::discover(repo)?;
    let wt = layout
        .branches()?
        .into_iter()
        .find(|(_, b)| b == "feat/terminal")
        .expect("linked checkout")
        .0;
    let empty = freehands::session::browse(home.path(), Some(&wt))?;
    assert_eq!(empty.len(), 1);
    assert_eq!(empty[0].title, "feat/terminal");
    assert_eq!(fs::read(repo.join("pending"))?, b"pre-session");
    assert_eq!(fs::read(wt.join("pending"))?, b"pre-session");
    fs::remove_file(repo.join("pending"))?;
    term.type_keys("verify current working directory\r");
    let mut ws = connect(&server).await?;
    let input = recv(&mut ws).await;
    assert!(input.to_string().contains("feat/terminal"), "{input}");
    run_tool(&mut ws, "wt", "printf linked > proof").await;
    let _ = recv(&mut ws).await;
    assert_eq!(fs::read(wt.join("proof"))?, b"linked");
    assert!(!repo.join("proof").exists());
    send(&mut ws, done("completed", say("verified!"))).await;
    term.until("verified!").await;
    assert_eq!(
        freehands::session::resolve(home.path(), &empty[0].id)?.title,
        "verify current working directory"
    );
    git(&wt, &["add", "-A"])?;
    git(&wt, &["commit", "-qm", "linked changes"])?;
    term.type_keys("/worktree finish -d\r");
    term.until("Merged").await;
    assert_eq!(fs::read(repo.join("proof"))?, b"linked");
    assert!(!wt.exists(), "{}", term.screen());
    assert_eq!(
        freehands::session::list(home.path(), &layout.main)?.len(),
        1
    );
    term.type_keys("/quit\r");
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let result = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()?;
    anyhow::ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}
fn init_worktree_repo(repo: &Path) -> anyhow::Result<()> {
    git(repo, &["init", "-q", "-b", "trunk"])?;
    for (key, value) in [
        ("user.name", "Tester"),
        ("user.email", "tester@example.org"),
        ("commit.gpgsign", "false"),
    ] {
        git(repo, &["config", key, value])?;
    }
    git(repo, &["commit", "--allow-empty", "-qm", "init"])
}

#[tokio::test]
async fn worktree_picker_names_validates_cancels_and_finishes() -> anyhow::Result<()> {
    use freehands::workspace::worktree::Layout;
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let repo = root.path();
    init_worktree_repo(repo)?;
    let layout = Layout::discover(repo)?;
    let (_server, mut term) = launch(repo, home.path()).await?;
    term.type_keys("/worktree\r");
    term.until("Create and move").await;
    assert_eq!(layout.branches()?.len(), 1);
    term.type_keys("\r");
    term.until("Branch").await;
    term.type_keys("discard-me");
    term.until("discard-me").await;
    term.type_keys("\x1b");
    term.until_gone("discard-me").await;
    term.type_keys("/rename KeptHere\r");
    term.until("Renamed").await;
    assert_eq!(layout.branches()?.len(), 1);
    term.type_keys("/worktree\r\r\r");
    term.until("Enter a branch name").await;
    term.type_keys("trunk\r");
    term.until("already exists").await;
    term.type_keys("\x01../invalid\r");
    term.until("Invalid branch").await;
    term.type_keys("\x01feat/named\tmissing-ref\r");
    term.until("Invalid base").await;
    assert_eq!(layout.branches()?.len(), 1);
    fs::write(repo.join("local.txt"), "leave here")?;
    term.type_keys("\x01trunk\t\x1b[C\x1b[C\r");
    term.until("Moved").await;
    let wt = layout
        .branches()?
        .into_iter()
        .find(|(_, b)| b == "feat/named")
        .expect("named branch")
        .0;
    assert!(wt.ends_with("feat-named"));
    let session = freehands::session::list(home.path(), &wt)?.remove(0);
    assert!(!wt.join("local.txt").exists());
    assert_eq!(fs::read(repo.join("local.txt"))?, b"leave here");
    fs::remove_file(repo.join("local.txt"))?;
    term.type_keys("/worktree\r\x1b[A\r");
    term.until("Merge feat/named into trunk?").await;
    term.type_keys("\r"); // Default is Cancel, never destructive.
    assert!(wt.is_dir());
    term.type_keys("/worktree\r\x1b[A\r\x1b[A\r");
    term.until("Merged").await;
    assert!(!wt.exists());
    git(repo, &["rev-parse", "--verify", "refs/heads/feat/named"])?;
    let returned = freehands::session::resolve(home.path(), &session.id)?;
    assert_eq!(returned.cwd, layout.main);
    assert_eq!(returned.title, "KeptHere");
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn worktree_picker_new_session_preserves_original() -> anyhow::Result<()> {
    use freehands::{session, workspace::worktree::Layout};
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let repo = root.path();
    init_worktree_repo(repo)?;
    let layout = Layout::discover(repo)?;
    // Seed the child with Git's spelling of the main checkout too (Windows
    // can otherwise retain a short TMP path in current_dir()).
    let (_server, mut term) = launch(&layout.main, home.path()).await?;
    term.type_keys("/rename Original\r");
    term.until("Renamed").await;
    let originals = session::list(home.path(), &layout.main)?;
    assert_eq!(originals.len(), 1, "expected the renamed main session");
    let original = originals[0].id.clone();
    fs::write(repo.join("pending"), "keep this")?;
    term.type_keys("/worktree\r\x1b[B\r");
    term.until("New isolated session").await;
    term.type_keys("feat/isolated\r");
    term.until("wt: feat/isolated").await;
    let wt = layout
        .branches()?
        .into_iter()
        .find(|(_, b)| b == "feat/isolated")
        .expect("isolated branch")
        .0;
    assert!(!wt.join("pending").exists());
    assert_eq!(fs::read(repo.join("pending"))?, b"keep this");
    assert_eq!(session::resolve(home.path(), &original)?.cwd, layout.main);
    let rows = session::list(home.path(), &wt)?;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].id, original);
    assert!(rows[0].title.is_empty());
    assert_eq!(
        session::resolve(home.path(), &rows[0].id)?.title,
        "feat/isolated"
    );
    term.type_keys("/rename Isolated\r");
    term.until("Renamed").await;
    assert_eq!(
        session::resolve(home.path(), &rows[0].id)?.title,
        "Isolated"
    );
    term.type_keys("/quit\r");
    term.until(&format!(
        "Session saved · freehands --resume {}",
        &rows[0].id[..8]
    ))
    .await;
    Ok(())
}

#[tokio::test]
async fn empty_worktree_resumes_from_main_before_the_first_message() -> anyhow::Result<()> {
    use freehands::{session, workspace::worktree::Layout};
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    init_worktree_repo(root.path())?;
    let main = Layout::discover(root.path())?.main;
    let home = home.path();
    // An ordinary empty session in the main checkout should stay hidden.
    let mut blank = Session::open(home, &main, Mode::Local, "model".into(), "low".into(), None)?;
    blank.save().await?;
    drop(blank);
    let branch = "feat/empty";
    let (_server, mut term) =
        super::pty::launch_terminal(&main, home, &["--worktree", branch, "--tool", "bash"]).await?;
    term.skip_project().await;
    let rows = session::browse(home, None)?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.calls, 0);
    assert_eq!(row.title, branch);
    assert_ne!(row.cwd, main);
    let prefix = &row.id[..8];
    term.type_keys("/quit\r");
    term.until(&format!("freehands --resume {prefix}")).await;
    wait_for_exit(term).await?;

    let listed = std::process::Command::new(crate::host::executable())
        .current_dir(&main)
        .env("FREEHANDS_HOME", home)
        .arg("sessions")
        .output()?;
    assert!(listed.status.success());
    let text = String::from_utf8(listed.stdout)?;
    assert!(text.contains(&row.id), "{text}");
    assert_eq!(text.matches(branch).count(), 1, "{text}");

    let (_server, mut picker) = start_terminal(&main, home, true).await?;
    picker.until(branch).await;
    picker.type_keys("\r");
    picker.until("Resumed").await;
    picker.type_keys("/rename PickedUp\r");
    picker.until("Renamed").await;
    assert_eq!(session::resolve(home, prefix)?.title, "PickedUp");
    picker.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn worktree_picker_merge_and_remove_require_confirmation() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let repo = root.path();
    init_worktree_repo(repo)?;
    let wt = freehands::workspace::worktree::add(home.path(), repo, Some("feature"), None).await?;
    fs::write(wt.join("proof"), "committed")?;
    git(&wt, &["add", "proof"])?;
    git(&wt, &["commit", "-qm", "add proof"])?;
    let (_server, mut term) = launch(repo, home.path()).await?;
    term.type_keys("/worktree\r");
    term.until("Create and move").await;
    term.type_keys("\t\t\r\r");
    term.until("Merge and keep").await;
    assert!(!repo.join("proof").exists());
    term.type_keys("\t\r");
    term.until("Merged").await;
    assert_eq!(fs::read(repo.join("proof"))?, b"committed");
    assert!(wt.exists());
    term.type_keys("/worktree\r\x1b[A\r\r");
    term.until("keep branch").await;
    term.type_keys("\r/worktree\r");
    term.until("Create and move").await;
    assert!(wt.exists(), "Default confirmation must cancel");
    term.type_keys("\x1b[A\r\r\t\r");
    term.until("Removed").await;
    assert!(!wt.exists());
    git(repo, &["rev-parse", "--verify", "refs/heads/feature"])?;
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn worktree_confirmation_rejects_branch_switch_and_dirty_checkout() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let repo = tempfile::tempdir()?;
    let root = repo.path();
    init_worktree_repo(root)?;
    let wt = freehands::workspace::worktree::add(home.path(), root, Some("trial"), None).await?;
    fs::write(wt.join("proof"), "keep")?;
    git(&wt, &["add", "proof"])?;
    git(&wt, &["commit", "-qm", "proof"])?;
    let (_server, mut term) = launch(root, home.path()).await?;
    term.type_keys("/worktree\r");
    term.until("Create and move").await;
    term.type_keys("\t\t\r");
    term.until("Merge which worktree?").await;
    term.type_keys("\r");
    term.until("Merge trial into trunk?").await;
    git(root, &["checkout", "-qb", "other"])?;
    term.type_keys("\t\r");
    term.until("destination branch changed").await;
    assert!(!root.join("proof").exists());
    term.type_keys("/worktree\r\x1b[A\r\r");
    term.until("keep branch").await;
    fs::write(wt.join("untracked"), "keep too")?;
    term.type_keys("\t\r");
    term.until("Could not complete removal").await;
    assert_eq!(fs::read(wt.join("untracked"))?, b"keep too");
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn multiline_paste_waits_for_explicit_submit() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("\x1b[200~first\r\nsecond\n\nthird\rlastline\r\n\x1b[201~");
    term.until("lastline").await;
    term.type_keys("suffix");
    term.until("suffix").await;
    term.type_keys("\r");
    let mut ws = connect(&server).await?;
    assert_eq!(
        self_history(&recv(&mut ws).await)[1]["content"][0]["text"],
        "first\nsecond\n\nthird\nlastline\nsuffix"
    );
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn resumed_peer_shutdown_does_not_chmod_wake_sockets() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (home, dir) = (home.path(), dir.path());
    let (_server_a, mut a) = launch(dir, home).await?;
    let mut session = Session::open(home, dir, Mode::Local, "model".into(), "low".into(), None)?;
    session.journal("user", "Resume for exit test").await?;
    session.save().await?;
    let id = session.meta.id.clone();
    drop(session);
    let (_server_b, mut b) =
        super::pty::launch_terminal(dir, home, &["--resume", &id, "--tool", "bash"]).await?;
    b.until("Resumed").await;
    let roster = || -> anyhow::Result<Vec<Value>> {
        let list = freehands::peer::run(home, dir, freehands::peer::Command::List)?;
        Ok(serde_json::from_str(&list)?)
    };
    assert_eq!(roster()?.len(), 2);
    b.type_keys("\x03");
    b.until("Press Ctrl+C again").await;
    b.type_keys("\x03");
    let tail = b.exit_output().await?;
    assert!(!tail.contains("SetFileSecurityA"), "{tail}");
    assert_eq!(roster()?.len(), 1);
    a.type_keys("/quit\r");
    let tail = a.exit_output().await?;
    assert!(!tail.contains("SetFileSecurityA"), "{tail}");
    Ok(())
}

#[tokio::test]
async fn starlark_inspector_sees_model_bindings_and_unlocks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "starlark"]).await?;
    term.skip_project().await;
    term.type_keys("start notebook\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    assert_eq!(first["tools"][0]["name"], "starlark");
    let prompt = first["input"][0].to_string();
    assert!(prompt.contains("Starlark notebook") && !prompt.contains("spawn("));
    term.type_keys("/code\r");
    term.until("Read only during turn").await;
    let args = json!({"action":"eval","code":"answer = 6 * 7"});
    send(&mut ws,done("star",json!([{"type":"function_call","name":"starlark","call_id":"cell","arguments":args.to_string()}]))).await;
    recv(&mut ws).await;
    term.until("int = 42").await;
    send(&mut ws, done("end", say("answer behind inspector"))).await;
    term.until("Run cell").await;
    term.type_keys("answ");
    term.until("Tab  answer").await;
    term.type_keys("\t = )");
    term.until("Parse error").await;
    Ok(())
}

#[tokio::test]
async fn fork_cli_and_slash_branch_independent_conversations() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let home = home.path();
    fs::create_dir(dir.path().join(".git"))?;
    let mut parent = Session::open(
        home,
        dir.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    parent.journal("user", "PriorQuestion").await?;
    parent.push(freehands::session::message("user", "PriorQuestion"));
    parent.save().await?;
    let (server, mut term) = super::pty::launch_terminal(
        dir.path(),
        home,
        &[
            "fork",
            &parent.meta.id[..8],
            "TryAnotherWay",
            "--tool",
            "bash",
        ],
    )
    .await?;
    term.until("Trust this folder").await;
    term.type_keys("n");
    let mut ws = connect(&server).await?;
    let request = recv(&mut ws).await;
    let history = self_history(&request);
    assert_eq!(history[0]["content"][0]["text"], "PriorQuestion");
    assert_eq!(
        history.last().expect("initial fork prompt")["content"][0]["text"],
        "TryAnotherWay"
    );
    send(&mut ws, done("response", say("NewAnswer"))).await;
    term.until("Worked for").await;
    let child = freehands::session::all(home)?
        .into_iter()
        .find(|m| m.id != parent.meta.id)
        .expect("forked conversation");
    assert_eq!(child.forked_from.as_ref(), Some(&parent.meta.id));
    term.type_keys("/fork\r");
    // Wait for the new chat, not a repaint of the first fork or a session
    // directory that's been published but hasn't been opened in the UI yet.
    term.until(&format!("Forked from {}", &child.id[..8])).await;
    // The loopback server hasn't answered model discovery. The saved choice
    // must be usable immediately, even on this second-generation fork.
    term.type_keys("/model\r");
    term.until("Current model").await;
    term.type_keys("\r");
    term.until("Set model to model").await;
    term.type_keys("/effort high\r");
    term.until("Set effort to high").await;
    term.type_keys("/usage\r");
    term.until("0 calls · model · high").await;
    term.type_keys("/rename Grandchild\r");
    term.until("Renamed:").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    let rows = freehands::session::all(home)?;
    assert_eq!(rows.len(), 3);
    let grandchild = rows
        .iter()
        .find(|m| m.title == "Grandchild")
        .expect("slash fork");
    assert_eq!(grandchild.forked_from.as_ref(), Some(&child.id));
    assert_eq!(grandchild.calls, 0);
    assert_eq!(grandchild.effort, "high");
    assert_eq!(child.effort, "low");
    assert_eq!(parent.meta.calls, 0);
    Ok(())
}

#[tokio::test]
async fn fork_picker_cancel_does_not_create_a_session() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let mut s = Session::open(
        home.path(),
        dir.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    s.journal("user", "PickerSource").await?;
    s.save().await?;
    let (_server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["fork", "--tool", "bash"]).await?;
    term.until("Fork a session").await;
    term.type_keys("\x1b");
    wait_for_exit(term).await?;
    assert_eq!(freehands::session::all(home.path())?.len(), 1);
    Ok(())
}

// Neither conversation is seeded: start both through real terminal commands.
// Hold the second parent response until the child sends its own first request.
#[tokio::test]
async fn fork_live_terminal_branches_then_reopens_without_parent() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    #[cfg(not(unix))]
    let dir = tempfile::tempdir()?;
    // Keep picker scope identical to the child's current_dir (macOS /var aliases).
    #[cfg(unix)]
    let root = std::env::temp_dir().canonicalize()?;
    #[cfg(unix)]
    let dir = tempfile::tempdir_in(root)?;
    let (home, dir) = (home.path(), dir.path());
    let (server, mut parent) = launch(dir, home).await?;
    parent.type_keys("SharedQuestion\r");
    let mut ws = connect(&server).await?;
    assert!(recv(&mut ws).await.to_string().contains("SharedQuestion"));
    send(&mut ws, done("first", say("SharedAnswer"))).await;
    parent.until("Worked for").await;
    let source = freehands::session::all(home)?.remove(0);
    parent.type_keys("ParentOnlyQuestion\r");
    assert!(
        recv(&mut ws)
            .await
            .to_string()
            .contains("ParentOnlyQuestion")
    );

    let (child_server, mut child) =
        super::pty::launch_terminal(dir, home, &["fork", "--tool", "bash"]).await?;
    child.until("SharedQuestion").await;
    child.type_keys("\r");
    child.until("Forked from").await;
    child.type_keys("ChildOnlyQuestion\r");
    let mut child_ws = connect(&child_server).await?;
    let child_input = recv(&mut child_ws).await["input"].to_string();
    for text in ["SharedQuestion", "SharedAnswer", "ChildOnlyQuestion"] {
        assert!(child_input.contains(text), "Missing {text}");
    }
    assert!(!child_input.contains("ParentOnlyQuestion"));
    send(&mut child_ws, done("fork", say("ChildOnlyAnswer"))).await;
    child.until("Worked for").await;
    send(&mut ws, done("second", say("ParentOnlyAnswer"))).await;
    parent.until("ParentOnlyAnswer").await;
    child.type_keys("/quit\r");
    parent.type_keys("/quit\r");
    wait_for_exit(child).await?;
    wait_for_exit(parent).await?;
    let rows = freehands::session::all(home)?;
    assert_eq!(rows.len(), 2);
    let fork = rows
        .iter()
        .find(|m| m.forked_from.as_ref() == Some(&source.id))
        .expect("child session");
    assert_eq!(fork.calls, 1);
    assert_eq!(freehands::session::resolve(home, &source.id)?.calls, 2);
    let journal =
        |id: &str| fs::read_to_string(home.join("sessions").join(id).join("journal.jsonl"));
    assert!(!journal(&source.id)?.contains("ChildOnly"));
    assert!(!journal(&fork.id)?.contains("ParentOnly"));
    freehands::session::remove(home, &source.id)?;
    let (server, mut resumed) =
        super::pty::launch_terminal(dir, home, &["--resume", &fork.id, "--tool", "bash"]).await?;
    resumed.until("ChildOnlyAnswer").await;
    resumed.type_keys("AfterRemoval\r");
    let mut ws = connect(&server).await?;
    let input = recv(&mut ws).await["input"].to_string();
    for text in [
        "SharedQuestion",
        "SharedAnswer",
        "ChildOnlyQuestion",
        "ChildOnlyAnswer",
        "AfterRemoval",
    ] {
        assert!(input.contains(text), "Missing {text} after resume");
    }
    assert!(!input.contains("ParentOnly"));
    send(&mut ws, done("third", say("StillIndependent"))).await;
    resumed.until("StillIndependent").await;
    resumed.type_keys("/quit\r");
    wait_for_exit(resumed).await
}

#[tokio::test]
async fn worktree_empty_session_returns_with_its_branch_title() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let repo = tempfile::tempdir()?;
    init_worktree_repo(repo.path())?;
    let layout = freehands::workspace::worktree::Layout::discover(repo.path())?;
    let (_server, mut term) = launch(&layout.main, home.path()).await?;
    term.type_keys("/worktree trial\r");
    term.until("Moved workspace").await;
    term.type_keys("/worktree finish\r");
    term.until("Merged trial into trunk").await;
    let rows = freehands::session::browse(home.path(), Some(&layout.main))?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "trial");
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn workspace_cleanup_in_terminal_checks_scope_cancel_and_trust() -> anyhow::Result<()> {
    use freehands::{session, workspace};
    let home = tempfile::tempdir()?;
    let home = home.path();
    let root = tempfile::tempdir()?;
    init_worktree_repo(root.path())?;
    let temp = tempfile::tempdir()?;
    init_worktree_repo(temp.path())?;
    let dir = workspace::worktree::Layout::discover(temp.path())?.main;
    let child = dir.join("nested");
    fs::create_dir(&child)?;
    fs::write(dir.join("note"), "safe")?;
    workspace::set_trust(home, &dir, true)?;
    let seed = |cwd: &Path, name: &str| -> anyhow::Result<()> {
        let mut s = Session::open(home, cwd, Mode::Local, "custom".into(), "low".into(), None)?;
        s.rename(name)
    };
    seed(&dir, "WorkspaceOne")?;
    seed(&dir, "NotFilteredIn")?;
    seed(&child, "NestedChat")?;
    let (_server, mut term) = launch(root.path(), home).await?;
    term.type_keys("/resume\r");
    term.until("Ctrl+W").await;
    term.type_keys("\x01WorkspaceOne");
    term.until("WorkspaceOne").await;
    term.type_keys("\x17");
    term.until("2 sessions").await;
    // Switch scope twice so we know the closed modal consumed Enter.
    term.type_keys("\r\x01");
    term.until("this folder · 0").await;
    term.type_keys("\x01");
    term.until("every folder · 1").await;
    assert_eq!(session::list(home, &dir)?.len(), 2);
    term.type_keys("\x17\t\r");
    term.until("Sessions moved").await;
    assert!(session::list(home, &dir)?.is_empty());
    assert_eq!(session::list(home, &child)?.len(), 1);
    assert_eq!(workspace::trust(home, &dir)?, Some(true));
    assert_eq!(fs::read(dir.join("note"))?, b"safe");
    seed(&dir, "WorkspaceTwo")?;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/resume\r\x01WorkspaceTwo\x06");
    term.until("Delete folder?").await;
    term.type_keys("\r\x01");
    term.until("this folder · 0").await;
    term.type_keys("\x01");
    term.until("every folder · 1").await;
    assert!(dir.is_dir());
    term.type_keys("\x06\t\r");
    term.until("Folder deleted").await;
    assert!(!dir.exists());
    assert_eq!(workspace::trust(home, &dir)?, None);
    assert!(session::list(home, &child)?.is_empty());
    assert_eq!(fs::read_dir(home.join("trash"))?.count(), 4);
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn default_auto_view_shows_inspections_without_replacing_live_bindings() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join("config.json"),
        r#"{"auto_providers":["starlark","bash"]}"#,
    )?;
    let (server, mut term) = super::pty::launch_terminal(dir.path(), home.path(), &[]).await?;
    term.skip_project().await;
    term.type_keys("use both providers\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    assert_eq!(first["tools"][0]["name"], "starlark");
    assert_eq!(first["tools"][1]["name"], "bash");
    term.type_keys("/code view starlark\r");
    term.until("Read only during turn").await;
    let live = json!([
        {"type":"function_call","name":"starlark","call_id":"a","arguments":json!({"action":"eval","code":"live_var = 42"}).to_string()}
    ]);
    send(&mut ws, done("live", live)).await;
    recv(&mut ws).await;
    term.until("int = 42").await;
    let calls = json!([
        {"type":"function_call","name":"starlark","call_id":"b","arguments":json!({"action":"inspect","code":"6 * 9"}).to_string()},
        {"type":"function_call","name":"bash","call_id":"c","arguments":json!({"action":"inspect","code":"echo $((1200+34))"}).to_string()}
    ]);
    send(&mut ws, done("mixed", calls)).await;
    recv(&mut ws).await;
    term.until("Inspect · isolated").await;
    send(&mut ws, done("end", say("done"))).await;
    term.until("Run cell").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/code view bash\r");
    term.until("1234").await;
    Ok(())
}

#[tokio::test]
async fn auto_apply_waits_for_turn_and_reload_uses_the_current_file() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let config = home.path().join("config.json");
    let initial = r#"{"auto_providers":["starlark","bash"]}"#;
    fs::write(&config, initial)?;
    let (server, mut term) = super::pty::launch_terminal(dir.path(), home.path(), &[]).await?;
    term.skip_project().await;
    term.type_keys("first turn\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    assert_eq!(first["tools"][1]["name"], "bash");
    term.type_keys("/settings\r");
    term.until("JSON · preview").await;
    term.type_keys("\t\x01\x1b[200~{\"auto_providers\":[\"sql\",\"starlark\"]}\x1b[201~");
    term.until("Modified").await;
    term.type_keys("\x13");
    term.until("Auto providers will update").await;
    let call = json!([{"type":"function_call","name":"bash","call_id":"a","arguments":json!({"action":"inspect","code":"echo still_enabled"}).to_string()}]);
    send(&mut ws, done("first", call)).await;
    let next = recv(&mut ws).await;
    assert!(
        next["input"]
            .as_array()
            .expect("turn input")
            .iter()
            .any(|item| item["output"]
                .as_str()
                .is_some_and(|out| out.contains("still_enabled"))),
        "{next}"
    );
    send(&mut ws, done("end", say("done"))).await;
    term.until("Auto providers · sql, starlark").await;
    term.type_keys("second turn\r");
    let mut ws = connect(&server).await?;
    let request = recv(&mut ws).await;
    assert_eq!(request["tools"][0]["name"], "sql");
    assert_eq!(request["tools"][1]["name"], "starlark");
    send(&mut ws, done("end2", say("second finished"))).await;
    term.until("second finished").await;
    fs::write(&config, initial)?;
    term.type_keys("/code auto\r");
    term.until("Auto providers · starlark, bash").await;
    Ok(())
}

#[tokio::test]
async fn auto_view_preserves_drafts_without_restricting_tools() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join("config.json"),
        r#"{"auto_providers":["javascript","starlark"]}"#,
    )?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("/code auto\r");
    term.until("live bindings reset").await;
    term.type_keys("/code view starlark\r");
    term.until("Run cell").await;
    term.type_keys("star_draft = 123");
    term.until("star_draft").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/code view javascript\r");
    term.until("Run cell").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/code view starlark\r");
    term.until("star_draft").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("show tools\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    assert_eq!(first["tools"][0]["name"], "javascript");
    assert_eq!(first["tools"][1]["name"], "starlark");
    assert_eq!(first["tools"].as_array().expect("tools").len(), 2);
    send(&mut ws, done("end", say("done"))).await;
    term.until("Worked for").await;
    let sessions = freehands::session::browse(home.path(), None)?;
    assert_eq!(sessions[0].code_mode.expect("session mode").name(), "auto");
    Ok(())
}

#[tokio::test]
async fn notebook_auto_renders_live_tables_and_toggles_without_changing_tools() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = super::pty::launch_terminal(
        dir.path(),
        home.path(),
        &["--auto-providers", "sql,starlark"],
    )
    .await?;
    term.skip_project().await;
    term.type_keys("run both providers\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    assert_eq!(first["tools"][0]["name"], "sql");
    assert_eq!(first["tools"][1]["name"], "starlark");
    let calls = json!([
        {"type":"function_call","name":"sql","call_id":"query","arguments":json!({"action":"eval","code":"SELECT i AS price FROM range(12) t(i)"}).to_string()},
        {"type":"function_call","name":"starlark","call_id":"star","arguments":json!({"action":"eval","code":"notebook_test = 726"}).to_string()}
    ]);
    send(&mut ws, done("mixed", calls)).await;
    recv(&mut ws).await;
    send(&mut ws, done("done", say("Completed both."))).await;
    term.until("Worked for").await;
    term.cancel_drag("▸ SQL [1]");
    term.until_visible("q7xz").await;
    assert!(term.screen().contains("▸ SQL [1]"));
    assert!(!term.screen().contains("6/12 rows"));
    term.type_keys("\x7f\x7f\x7f\x7f");
    term.click_label("▸ SQL [1]");
    term.until("6/12 rows").await;
    term.type_keys("/notebook\r");
    term.until("Tasks (2)").await;
    term.type_keys("/notebook\r");
    term.until("6/12 rows").await;
    term.type_keys("check providers\r");
    let second = recv(&mut ws).await;
    assert_eq!(second["tools"], first["tools"]);
    send(&mut ws, done("finish", say("Still auto."))).await;
    term.until("Still auto.").await;
    Ok(())
}

#[tokio::test]
async fn code_mode_status_reports_partial_auto_and_refreshes_without_changing_defaults()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let config = home.path().join("config.json");
    let initial = r#"{"auto_providers":["bash","missing_provider"]}"#;
    fs::write(&config, initial)?;
    let (_, mut term) = super::pty::launch_terminal(dir.path(), home.path(), &[]).await?;
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("Auto · 1/2").await;
    term.type_keys("\x1b[15~");
    term.until("missing_provider:").await;
    term.until_visible("Copy to clipboard").await;
    term.until_visible("Submit Issue").await;
    term.until_visible("Auto skipped these providers:").await;
    // Navigation and ordinary typing must not dismiss the warning pane or
    // reach the underlying composer. F5 toggles it without reporting data.
    term.type_keys("\x1b[Hq\x1b[F\x1b[15~");
    term.until("Ask anything").await;
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&config)?)?;
    assert_eq!(saved["auto_providers"], json!(["bash", "missing_provider"]));
    assert!(saved.get("tool").is_none());
    // The enabled set stays the same. A reload must still replace the warning.
    saved["auto_providers"] = json!(["bash"]);
    fs::write(&config, serde_json::to_vec(&saved)?)?;
    term.type_keys("/code auto\r");
    term.until("Auto · 1/1").await;
    term.type_keys("/code bash\r");
    term.until("Bash ▾").await;
    // The PTY child may see a resolved cwd (e.g. /private/var vs /var on macOS).
    // This home is isolated; check its only session without filtering by cwd.
    let sessions = freehands::session::all(home.path())?;
    let [saved] = sessions.as_slice() else {
        anyhow::bail!("expected one saved session, got {}", sessions.len());
    };
    assert_eq!(
        saved.code_mode.expect("mode saved to session").name(),
        "bash"
    );
    let id = &saved.id;
    term.type_keys("/reset\r");
    term.until("Auto · 1/1").await;
    term.type_keys(&format!("/resume {id}\r"));
    term.until("Bash ▾").await;
    Ok(())
}

#[tokio::test]
async fn resume_hint_reopens_history_and_saved_code_mode() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    fs::create_dir(dir.path().join(".git"))?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("/code starlark\r");
    term.until("live bindings reset").await;
    term.type_keys("first question\r");
    let mut ws = connect(&server).await?;
    assert_eq!(recv(&mut ws).await["tools"][0]["name"], "starlark");
    send(&mut ws, done("first", say("EarlierAnswer"))).await;
    term.until("Worked for").await;
    let saved = freehands::session::browse(home.path(), None)?;
    assert_eq!(saved.len(), 1);
    let prefix = &saved[0].id[..8];
    term.type_keys("/quit\r");
    term.until(&format!("freehands --resume {prefix}")).await;
    wait_for_exit(term).await?;

    for args in [vec!["--resume", prefix], vec!["-c"]] {
        let (server, mut term) =
            super::pty::launch_terminal(dir.path(), home.path(), &args).await?;
        term.until("Resumed").await;
        term.type_keys("continue here\r");
        let mut ws = connect(&server).await?;
        let request = recv(&mut ws).await;
        assert_eq!(request["tools"][0]["name"], "starlark");
        let history = self_history(&request);
        assert!(history.iter().any(|item| {
            item["role"] == "assistant" && item["content"][0]["text"] == "EarlierAnswer"
        }));
        assert_eq!(
            history.last().expect("new prompt")["content"][0]["text"],
            "continue here"
        );
        send(&mut ws, done("next", say("NextAnswer"))).await;
        term.until("Worked for").await;
        term.type_keys("/quit\r");
        wait_for_exit(term).await?;
    }
    let rows = freehands::session::browse(home.path(), None)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, saved[0].id);
    assert_eq!(rows[0].calls, 3);
    Ok(())
}

#[tokio::test]
async fn composer_slash_completion_and_live_inline_mentions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let commands = home.path().join("commands");
    fs::create_dir(&commands)?;
    fs::write(commands.join("review.md"), "Review $ARGUMENTS")?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("?");
    term.until_visible("Shortcuts").await;
    term.type_keys("?");
    term.until_gone("Shortcuts").await;
    term.type_keys("/rev");
    term.until_visible("Skill or custom prompt").await;
    term.type_keys("\tλ @fresh end");
    term.until_visible(" end").await;
    term.type_keys("\x1b[D\x1b[D\x1b[D\x1b[D");
    fs::create_dir(dir.path().join("src"))?;
    fs::write(dir.path().join("src/Fresh.rs"), "")?;
    term.until_visible("@src/Fresh.rs").await;
    term.type_keys("\t\r");
    let mut ws = connect(&server).await?;
    assert_eq!(
        self_history(&recv(&mut ws).await)[1]["content"][0]["text"],
        "Review λ @src/Fresh.rs  end"
    );
    Ok(())
}

#[tokio::test]
async fn queued_prompts_expand_once_and_interrupt_restores_the_draft() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let commands = home.path().join("commands");
    fs::create_dir_all(&commands)?;
    fs::write(commands.join("plan.md"), "/quit $ARGUMENTS")?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    // Insert in the middle using the real terminal's left arrow.
    term.type_keys("stat\x1b[Dr\r");
    let mut ws = connect(&server).await?;
    assert_eq!(
        self_history(&recv(&mut ws).await)[1]["content"][0]["text"],
        "start"
    );
    term.type_keys("/plan first\r");
    term.until("queued").await;
    term.type_keys("second\rthird\rtailZ");
    term.until("Z").await;
    send(&mut ws, done("first", say("next"))).await;
    let next = recv(&mut ws).await;
    assert_eq!(
        next["input"]
            .as_array()
            .and_then(|v| v.last())
            .expect("queued message")["content"][0]["text"],
        "/quit first"
    );
    term.type_keys("\x03");
    term.until("Interrupted").await;
    term.type_keys("!\r");
    let mut ws = connect(&server).await?;
    let resumed = recv(&mut ws).await;
    let messages: Vec<_> = self_history(&resumed)
        .iter()
        .filter(|item| item["role"] == "user")
        .map(|item| &item["content"][0]["text"])
        .collect();
    assert_eq!(messages, ["start", "/quit first", "second\nthird\ntailZ!"]);
    Ok(())
}

#[tokio::test]
async fn worksheet_pages_and_exports_the_full_sorted_sql_result() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let downloads = home.path().join("Downloads");
    std::fs::create_dir(&downloads)?;
    let user = home.path().as_os_str();
    let (_server, mut term) = super::pty::launch_terminal_env(
        dir.path(),
        home.path(),
        &["--tool", "sql"],
        &[("HOME", user), ("USERPROFILE", user)],
    )
    .await?;
    term.skip_project().await;
    term.type_keys("/code\r");
    term.until("Run cell").await;
    // Uppercase in the source, lowercase in the generated DuckDB column name.
    term.type_keys("FROM RANGE(10003) ORDER BY 1");
    term.until("ORDER BY 1").await;
    term.click_label("Run cell");
    term.until_visible("CSV").await;
    term.until_gone("Running…").await;
    term.click_label("▼");
    term.until_visible("7–12/10003 rows").await;
    // Alt+arrows/Home/End target the last visible result, not the draft.
    term.type_keys("\x1b[1;3B");
    term.until_visible("13–18/10003 rows").await;
    term.type_keys("\x1b[1;3A");
    term.until_visible("7–12/10003 rows").await;
    term.type_keys("\x1b[1;3F");
    term.until_visible("10003–10003/10003 rows").await;
    term.type_keys("\x1b[1;3H");
    term.until_visible("1–6/10003 rows").await;
    term.click_label("▼");
    term.until_visible("7–12/10003 rows").await;
    term.click_label("range");
    term.until_visible("1–6/10003 rows").await;
    term.click_label("range");
    term.until_visible("10002").await;
    term.click_label("CSV");
    term.until_visible("Saved 10003 of 10003 rows").await;
    let entries = std::fs::read_dir(downloads)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(entries.len(), 1);
    let csv = std::fs::read_to_string(entries[0].path())?;
    let mut expected = String::from("\"range\"\r\n");
    for n in (0..10003).rev() {
        expected.push_str(&format!("\"{n}\"\r\n"));
    }
    assert_eq!(csv.len(), expected.len());
    assert!(
        csv == expected,
        "expected the entire sorted result in CSV order"
    );
    // A second export via Alt+E must keep the active descending sort.
    fs::remove_file(entries[0].path())?;
    term.type_keys("\x1b[1;3B");
    term.until_visible("7–12/10003 rows").await;
    term.until_gone("Saved 10003").await;
    term.type_keys("\x1be");
    term.until_visible("Saved 10003 of 10003 rows").await;
    let second = fs::read_dir(home.path().join("Downloads"))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(second.len(), 1);
    assert!(fs::read_to_string(second[0].path())? == expected);
    Ok(())
}

#[tokio::test]
async fn worksheet_user_cells_share_the_model_interpreter_without_inventing_a_call()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "starlark"]).await?;
    term.skip_project().await;
    term.until_visible("↑ Send").await;
    term.type_keys("/code\r");
    term.until_visible("Run cell").await;
    term.type_keys("worksheet_total = 6 * 7");
    term.until_visible("6 * 7").await;
    term.until_visible("Run cell").await;
    term.click_label("Run cell");
    term.until_visible("int = 42").await;
    term.type_keys("\x1b");
    term.until_visible("Ask anything").await;
    term.type_keys("inspect my value\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    let input = first["input"].to_string();
    assert!(input.contains("The user ran a starlark cell"), "{input}");
    assert!(
        !input.contains("function_call") && !input.contains("worksheet_total"),
        "{input}"
    );
    let args = json!({"action":"eval", "code":"worksheet_total + 5"});
    send(&mut ws, done("live",json!([{"type":"function_call","name":"starlark","call_id":"live","arguments":args.to_string()}]))).await;
    let next = recv(&mut ws).await;
    let result = next["input"]
        .as_array()
        .expect("continuation")
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "live")
        .expect("result for the model cell");
    assert!(
        result["output"]
            .as_str()
            .is_some_and(|s| s.lines().any(|line| line == "47")),
        "{result}"
    );
    send(&mut ws, done("end", say("calculation complete"))).await;
    term.until_visible("Worked for").await;
    term.until_visible("↑ Send").await;
    term.type_keys("/code\r");
    term.until_visible("Run cell").await;
    term.type_keys("worksheet_to");
    term.until_visible("Tab  worksheet_total").await;
    term.type_keys("\t = )");
    term.until_visible("Parse error").await;
    Ok(())
}

#[tokio::test]
async fn context_delete_is_confirmed_paired_and_reversible() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let (home, work) = (home.path(), work.path());
    let open = |id| Session::open(home, work, Mode::Local, "model".into(), "low".into(), id);
    let mut session = open(None)?;
    let id = session.meta.id.clone();
    let dir = session.dir.clone();
    let user = freehands::session::message("user", "Only keep this question");
    session.journal("user", "Only keep this question").await?;
    session.push(user.clone());
    session.push(json!({"type":"function_call","name":"bash","call_id":"old"}));
    session.push(freehands::session::tool_output("old", "PastResult"));
    session.save().await?;
    drop(session);
    let transcript = dir.join("transcript.json");
    let original = fs::read(&transcript)?;
    let journal = fs::read(dir.join("journal.jsonl"))?;
    let (_server, mut term) =
        super::pty::launch_terminal(work, home, &["--resume", &id, "--tool", "bash"]).await?;
    term.skip_project().await;
    term.type_keys("/context\r");
    term.until("PastResult").await;
    term.type_keys("\x1b[3~");
    term.until("Delete call AND output").await;
    term.type_keys("\x1b");
    term.until_gone("Delete call AND output").await;
    assert_eq!(fs::read(&transcript)?, original);
    term.until_visible("Delete item…").await;
    term.click_label("Delete item…");
    term.until_visible("Confirm delete (Y)").await;
    term.click_label("PastResult");
    term.until_gone("Delete call AND output").await;
    assert_eq!(fs::read(&transcript)?, original);
    term.type_keys("\x1b[3~");
    term.until("Delete call AND output").await;
    term.type_keys("y");
    term.until("Saved transcript.json").await;
    let doc: Value = serde_json::from_slice(&fs::read(&transcript)?)?;
    assert_eq!(doc["items"], json!([user]));
    assert_eq!(fs::read(dir.join("journal.jsonl"))?, journal);
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    assert!(open(Some(&id))?.rollback());
    Ok(())
}

#[tokio::test]
async fn worksheet_retry_and_pop_keep_the_correct_draft() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (_server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "starlark"]).await?;
    term.skip_project().await;
    term.type_keys("/code\r");
    term.until("Run cell").await;
    term.type_keys("retry_value = 42 // 0");
    term.until("42 // 0").await;
    term.click_label("Run cell");
    term.until("Evaluation failed · draft retained").await;
    // Repair just the denominator. The binding proves the failed source was retained.
    term.type_keys("\x7f1");
    term.until("42 // 1").await;
    term.click_label("Run cell");
    term.until("int = 42").await;
    term.until_gone("Running…").await;
    term.type_keys("after_pop = ");
    term.until("after_pop").await;
    term.click_label("Pop");
    term.until("Pop last cell?").await;
    term.type_keys("n");
    term.until_gone("Pop last cell?").await;
    term.click_label("Pop");
    term.until("Pop last cell?").await;
    term.type_keys("y");
    term.until("Bindings restored · file and process effects remain")
        .await;
    term.until_gone("int = 42").await;
    term.type_keys("73");
    term.until("after_pop = 73").await;
    term.click_label("Run cell");
    term.until("int = 73").await;
    Ok(())
}

#[tokio::test]
async fn worksheet_tabs_keep_drafts_and_resume_as_offline_previews() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (dir, home) = (dir.path(), home.path());
    fs::create_dir(dir.join(".git"))?;
    fs::write(
        home.join("config.json"),
        r#"{"auto_providers":["bash","starlark"]}"#,
    )?;
    let (server, mut term) = super::pty::launch_terminal(dir, home, &[]).await?;
    term.skip_project().await;
    term.type_keys("/code view bash\r");
    term.until("Run cmd").await;
    term.type_keys("echo parked");
    term.until("echo parked").await;
    term.click_label("Starlark");
    term.until("Run cell").await;
    term.type_keys("star_parked = 17");
    term.until("star_parked").await;
    term.type_keys("\x1b[5;5~");
    term.until("echo parked").await;
    term.type_keys("\x1b[6;5~");
    term.until("star_parked").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("/code\r");
    term.until("star_parked").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    term.type_keys("save a value\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    assert_eq!(first["tools"][0]["name"], "bash");
    assert_eq!(first["tools"][1]["name"], "starlark");
    let args = json!({"action":"eval", "code":"saved_number = 198 * 2\nprint(saved_number)"});
    let call = json!({"type":"function_call","call_id":"s","name":"starlark","arguments":args.to_string()});
    send(&mut ws, done("cell", json!([call]))).await;
    recv(&mut ws).await;
    send(&mut ws, done("end", say("Saved."))).await;
    term.until("Worked for").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    let id = freehands::session::browse(home, None)?[0].id.clone();
    let journal = home.join("sessions").join(&id).join("journal.jsonl");
    let original = fs::read(&journal)?;
    let (_server, mut resumed) = super::pty::launch_terminal(dir, home, &["--resume", &id]).await?;
    resumed.until("Resumed").await;
    resumed.type_keys("/code\r");
    resumed.until("Previous session · not re-executed").await;
    resumed.type_keys("\x1b");
    resumed.until("Ask anything").await;
    resumed.type_keys("/code\r");
    resumed.until("396").await;
    assert_eq!(fs::read(journal)?, original);
    Ok(())
}

#[tokio::test]
async fn notebook_dock_filters_live_bindings_and_jumps_to_source() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = super::pty::launch_terminal(
        dir.path(),
        home.path(),
        &["--tool", "starlark", "--notebook=false"],
    )
    .await?;
    term.skip_project().await;
    term.type_keys("record readings\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    let args = json!({"action":"eval", "description":"Read sensors",
        "code":"north = 37\nsouth = 58\nprint(north + south)"});
    let calls = json!([{"type":"function_call", "name":"starlark", "call_id":"sensors",
        "arguments":args.to_string()}]);
    send(&mut ws, done("reading", calls)).await;
    recv(&mut ws).await;
    send(&mut ws, done("loaded", say("Recorded."))).await;
    term.until("Worked for").await;
    term.type_keys("/notebook\r");
    term.until("int = 58").await;
    term.click_label("Filter bindings");
    term.type_keys("NORTH\r");
    term.until_gone("int = 58").await;
    term.click_label("int = 37");
    term.click_label("Cells");
    term.until("Starlark  Read sensors").await;
    term.click_label("Starlark  Read sensors");
    term.until("print(north + south)").await;
    term.type_keys("next question\r");
    let second = recv(&mut ws).await;
    assert_eq!(second["tools"], first["tools"]);
    send(&mut ws, done("next", say("Unchanged."))).await;
    term.until("Unchanged.").await;
    Ok(())
}

#[tokio::test]
async fn worksheet_history_preserves_the_live_draft_and_journal() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "starlark"]).await?;
    term.skip_project().await;
    term.type_keys("compute a value\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    let args = json!({"action":"eval", "code":"print(246 * 2)", "description":"Double it"});
    let call = json!({"type":"function_call", "call_id":"c", "name":"starlark", "arguments":args.to_string()});
    send(&mut ws, done("cell", json!([call]))).await;
    recv(&mut ws).await;
    send(&mut ws, done("end", say("Finished."))).await;
    term.until("Worked for").await;
    let id = freehands::session::browse(home.path(), None)?[0].id.clone();
    let path = home.path().join("sessions").join(id).join("journal.jsonl");
    let original = fs::read(&path)?;
    term.type_keys("/code\r");
    term.until("Run cell").await;
    term.type_keys("next_value = 7");
    term.until("next_value = 7").await;
    term.type_keys("\x1b[17~"); // F6, history
    term.until("R1  [1]").await;
    term.type_keys("\x1b[17~");
    term.until("next_value = 7").await;
    term.type_keys("\x1b");
    term.until("Ask anything").await;
    assert_eq!(fs::read(path)?, original);
    Ok(())
}

// Exercise agent/worktree's migration invariant through the real terminal.
// Open the result with the reference restore engine, including on the other host.
#[tokio::test]
async fn worktree_move_transfers_binary_edits_and_rust_undo() -> anyhow::Result<()> {
    use freehands::session::{self, Mode, Session, undo::Snapshots};
    use freehands::workspace::worktree::Layout;
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    init_worktree_repo(root.path())?;
    let layout = Layout::discover(root.path())?;
    let main = &layout.main;
    fs::write(main.join("keep.txt"), "original")?;
    git(main, &["add", "keep.txt"])?;
    git(main, &["commit", "-qm", "before"])?;
    let (server, mut term) = launch(main, home.path()).await?;
    term.type_keys("move my files\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    run_tool(
        &mut ws,
        "edit",
        r"printf changed > keep.txt; printf '\000\377\002' > added.txt; chmod +x added.txt",
    )
    .await;
    recv(&mut ws).await;
    send(&mut ws, done("ready", say("Ready to move"))).await;
    term.until("Worked for").await;
    let original = session::list(home.path(), main)?.remove(0);
    let dir = home.path().join("sessions").join(&original.id);
    let bad = dir.join("outputs/diff-bad.patch");
    fs::write(&bad, "[broken\n")?;
    term.type_keys("/worktree feat/transfer\r");
    // Wait for the failed transaction, not a second input burst that can
    // coalesce with /worktree on ConPTY. The retry reuses the same branch.
    term.until("Invalid patch header").await;
    assert_eq!(layout.branches()?.len(), 1);
    assert_eq!(session::resolve(home.path(), &original.id)?.cwd, *main);
    assert_eq!(fs::read(main.join("keep.txt"))?, b"changed");
    assert_eq!(fs::read(main.join("added.txt"))?, [0, 255, 2]);
    fs::remove_file(bad)?;
    term.type_keys("/worktree feat/transfer\r");
    term.until("Moved workspace").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    let meta = session::resolve(home.path(), &original.id)?;
    let linked = &meta.cwd;
    assert_ne!(linked, main);
    assert_eq!(fs::read(main.join("keep.txt"))?, b"original");
    assert!(!main.join("added.txt").exists());
    assert_eq!(fs::read(linked.join("keep.txt"))?, b"changed");
    assert_eq!(fs::read(linked.join("added.txt"))?, [0, 255, 2]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(linked.join("added.txt"))?.permissions().mode() & 0o777,
            0o755
        );
    }
    let saved = Session::open(
        home.path(),
        linked,
        Mode::Local,
        meta.model,
        meta.effort,
        Some(&original.id),
    )?;
    let db = Snapshots::new(&saved)?;
    let plan = db.preview(None).await?;
    assert_eq!(plan.steps.len(), 2);
    db.undo(&plan, false).await?;
    assert_eq!(fs::read(linked.join("keep.txt"))?, b"original");
    assert!(!linked.join("added.txt").exists());
    Ok(())
}

#[tokio::test]
async fn worktree_move_all_never_cleans_the_staged_file() -> anyhow::Result<()> {
    use freehands::workspace::worktree::Layout;
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    init_worktree_repo(root.path())?;
    let layout = Layout::discover(root.path())?;
    let main = &layout.main;
    fs::write(main.join("staged"), "mine")?;
    git(main, &["add", "staged"])?;
    fs::write(main.join("wip"), "unstaged")?;
    let (_server, mut term) = launch(main, home.path()).await?;
    term.type_keys("/worktree feat/move\r");
    term.until("Pre-session").await;
    term.type_keys("1");
    term.until("Moved workspace").await;
    let linked = layout
        .branches()?
        .into_iter()
        .find(|(_, b)| b == "feat/move")
        .expect("moved branch")
        .0;
    for dir in [main, &linked] {
        assert_eq!(fs::read(dir.join("staged"))?, b"mine");
    }
    git(main, &["diff", "--exit-code", "--", "staged"])?;
    git(main, &["ls-files", "--error-unmatch", "staged"])?;
    assert_eq!(fs::read(linked.join("wip"))?, b"unstaged");
    assert!(!main.join("wip").exists());
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn diff_compares_current_files_to_last_or_first_turn_and_git_without_editing_history()
-> anyhow::Result<()> {
    use freehands::session::{Mode, Session, undo::Snapshots};
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let cwd = root.path();
    init_worktree_repo(cwd)?;
    let file = cwd.join("topic [a]");
    fs::write(&file, "committed-line\n")?;
    git(cwd, &["add", "."])?;
    git(cwd, &["commit", "-qm", "base"])?;
    let mut s = Session::open(
        home.path(),
        cwd,
        Mode::Local,
        "gpt-5.4".into(),
        "low".into(),
        None,
    )?;
    s.journal("user", "show changes").await?;
    s.save().await?;
    fs::write(&file, "first-snapshot\n")?;
    for text in ["second-snapshot\n", "working-copy\n"] {
        let turn = Snapshots::new(&s)?.checkpoint("edit").await?;
        fs::write(&file, text)?;
        fs::write(cwd.join("topic a"), text)?;
        turn.finish().await?;
    }
    let id = s.meta.id.clone();
    let path = s.dir.join("snapshots.json");
    let history = fs::read(&path)?;
    drop(s);
    let (_server, mut term) =
        super::pty::launch_terminal(cwd, home.path(), &["--resume", &id]).await?;
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("Resumed").await;
    term.type_keys("/diff missing\r");
    term.until_visible("No changes").await;
    term.type_keys("/diff topic [a]\r");
    term.until_visible("second-snapshot").await;
    assert!(!term.screen().contains("topic a"));
    term.type_keys("/diff all topic [a]\r");
    term.until_visible("first-snapshot").await;
    term.type_keys("/diff git\r");
    term.until_visible("committed-line").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    assert_eq!(fs::read(path)?, history);
    assert_eq!(fs::read_to_string(file)?, "working-copy\n");
    Ok(())
}

#[tokio::test]
async fn incoming_git_patch_is_read_only_and_replays_without_the_branch() -> anyhow::Result<()> {
    use freehands::session::{self, undo::GitUpdate};
    let home = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let cwd = root.path();
    init_worktree_repo(cwd)?;
    git(cwd, &["checkout", "-qb", "delivery"])?;
    fs::write(cwd.join("keep.txt"), "from-upstream\n")?;
    git(cwd, &["add", "."])?;
    git(cwd, &["commit", "-qm", "deliver"])?;
    git(cwd, &["checkout", "-q", "trunk"])?;
    let (server, mut term) = launch(cwd, home.path()).await?;
    term.type_keys("update and edit\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    run_tool(
        &mut ws,
        "edit",
        "git merge --ff-only delivery && printf ours > added.txt",
    )
    .await;
    recv(&mut ws).await;
    assert_eq!(fs::read_to_string(cwd.join("added.txt"))?, "ours");
    send(&mut ws, done("changed", say("Changes ready"))).await;
    term.until_visible("Worked for").await;
    term.until_visible("Git · trunk").await;
    term.type_keys("/undo\r");
    term.until("Undo these changes?").await;
    term.type_keys("\x1b[B\r");
    term.until("Undone:").await;
    assert!(!cwd.join("added.txt").exists());
    assert_eq!(
        fs::read_to_string(cwd.join("keep.txt"))?.trim(),
        "from-upstream"
    );
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    let meta = session::browse(home.path(), None)?.remove(0);
    let dir = home.path().join("sessions").join(&meta.id);
    let journal = fs::read_to_string(dir.join("journal.jsonl"))?;
    let rows = journal
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let updates: Vec<_> = rows.iter().filter(|r| r["role"] == "git_update").collect();
    assert_eq!(updates.len(), 1);
    let update: GitUpdate = serde_json::from_str(updates[0]["text"].as_str().expect("update"))?;
    git(cwd, &["branch", "-D", "delivery"])?;
    fs::write(cwd.join("keep.txt"), "unrelated-new-save\n")?;
    let shown = update.patch(&dir).await?;
    assert!(
        shown.contains("+from-upstream")
            && !shown.contains("ours")
            && !shown.contains("unrelated-new-save")
    );
    let (_server, mut term) =
        super::pty::launch_terminal(cwd, home.path(), &["--resume", &meta.id]).await?;
    term.until_visible("Resumed").await;
    term.until_visible("Git · trunk").await;
    term.click_label("Git · trunk");
    term.until_visible("keep.txt").await;
    term.click_label("keep.txt");
    term.until_visible("+from-upstream").await;
    assert!(!term.screen().contains("unrelated-new-save"));
    term.type_keys("/quit\r");
    wait_for_exit(term).await
}

#[tokio::test]
async fn inline_cell_checks_before_running_and_preserves_the_question() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "starlark"]).await?;
    term.skip_project().await;
    term.type_keys("inspect my value");
    term.until_visible("Ask ▾").await;
    term.click_label("Ask ▾");
    term.until_visible("Ask the agent").await;
    term.type_keys("\x1b[B\r");
    term.until_visible("Run cell").await;
    term.type_keys("\x1b[200~inline_total = )\x1b[201~\r");
    term.until_visible("Ctrl+Enter force").await;
    // Correct only the last character. The failed check retained the source.
    term.type_keys("\x7f6 * 7\r");
    term.until_visible("Write a cell").await;
    term.type_keys("inline_to");
    term.until_visible("Tab  inline_total").await;
    term.type_keys("\t + 5");
    term.until_visible("inline_total + 5").await;
    term.click_label("Run cell");
    term.until_visible("Write a cell").await;
    term.type_keys("\x1b");
    term.until_visible("inspect my value").await;
    term.type_keys("\r");
    let mut ws = connect(&server).await?;
    let first = recv(&mut ws).await;
    let input = first["input"].to_string();
    assert!(input.contains("inspect my value"), "{input}");
    assert!(!input.contains("inline_total"), "{input}");
    assert!(input.contains("The user ran a starlark cell"), "{input}");
    send(&mut ws, done("end", say("both cells ran"))).await;
    term.until("Worked for").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    let meta = freehands::session::browse(home.path(), None)?.remove(0);
    let dir = home.path().join("sessions").join(meta.id);
    let rows = fs::read_to_string(dir.join("journal.jsonl"))?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let cells: Vec<_> = rows.iter().filter(|row| row["role"] == "tool").collect();
    assert_eq!(cells.len(), 2, "{cells:?}");
    assert_eq!(cells[0]["command"], "inline_total = 6 * 7");
    assert_eq!(cells[1]["command"], "inline_total + 5");
    assert!(
        cells[1]["output"]
            .as_str()
            .is_some_and(|s| s.lines().any(|line| line == "47"))
    );
    Ok(())
}

#[tokio::test]
async fn replay_joins_reversed_samples_by_output_file_without_process_arguments()
-> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let (home, work) = (home.path(), work.path());
    let mut session = Session::open(home, work, Mode::Local, "model".into(), "low".into(), None)?;
    let id = session.meta.id.clone();
    let dir = session.dir.clone();
    session.push(freehands::session::message("user", "compare runs"));
    session.save().await?;
    drop(session);
    let mut events = String::new();
    let mut journal = String::new();
    for (key, name) in [("b", "second-child"), ("a", "first-child")] {
        events.push_str(&format!(
            "{}\n",
            json!({"kind":"resources", "data":{
                "command":"echo same", "output_file":key, "cpu":0.5, "ram":2,
                "members":[{"pid":77, "parent":null, "created":11, "running":true,
                    "bytes":512, "image":format!(r"X:\hidden\{name}"), "command":"do-not-replay"}]
            }})
        ));
    }
    for (key, label) in [("a", "First sample"), ("b", "Second sample")] {
        events.push_str(&format!(
            "{}\n",
            json!({"kind":"tool_call", "data":{
                "command":"echo same", "output_file":key
            }})
        ));
        journal.push_str(&format!(
            "{}\n",
            json!({"role":"tool", "ts":1,"tool":"bash",
                "command":"echo same", "output":"same\n[eval 0]", "exit":0,
                "text":format!("{label} · exit 0 · 0.3s")
            })
        ));
    }
    fs::write(dir.join("events.jsonl"), events)?;
    fs::write(dir.join("journal.jsonl"), journal)?;
    let (_server, mut term) =
        super::pty::launch_terminal(work, home, &["--resume", &id, "--tool", "bash"]).await?;
    term.skip_project().await;
    term.until_visible("First sample").await;
    term.click_label("First sample");
    term.until_visible("Processes (1)").await;
    term.click_label("Processes (1)");
    term.until_visible("first-child").await;
    let view = term.screen();
    for private in ["second-child", "hidden", "do-not-replay", "1 running"] {
        assert!(!view.contains(private), "{view}");
    }
    // The global process inspector has its own session -> command -> PID
    // tree. Both calls used the same code and PID. The newest job comes
    // first, starts folded, and must join the second resource record by key.
    term.type_keys("/subprocesses\r");
    term.until_visible("2 jobs").await;
    term.until_visible("└─▸ echo same").await;
    term.type_keys("\x1b[B\x1b[C");
    term.until_visible("77 second-child").await;
    term.until_visible("last seen").await;
    let view = term.screen();
    for private in ["first-child", "hidden", "do-not-replay"] {
        assert!(!view.contains(private), "{view}");
    }
    term.type_keys("a");
    term.until_visible("No active commands in this instance")
        .await;
    term.type_keys("a");
    term.until_visible("77 second-child").await;
    term.type_keys("\x1b");
    term.until_visible("first-child").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await
}

#[tokio::test]
async fn live_cell_process_disclosure_keeps_the_same_pid_after_exit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let gate = fs::File::create(dir.path().join("hold-job"))?;
    gate.lock()?;
    fs::write(dir.path().join("report-pid"), [])?;
    let (server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "javascript"]).await?;
    term.skip_project().await;
    term.type_keys("observe the helper\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    let exe = serde_json::to_string(&std::env::current_exe()?)?;
    let code = format!("run({exe}, ['--ignored','--exact','notebook::held_job'])");
    let args = json!({"action":"eval", "code":code, "description":"Observe child"});
    let call = json!({"type":"function_call","call_id":"job","name":"javascript","arguments":args.to_string()});
    send(&mut ws, done("job", json!([call]))).await;
    let path = dir.path().join("held.pid");
    wait_for_file(&path).await?;
    let pid = fs::read_to_string(path)?;
    term.until_visible("▸ JavaScript").await;
    term.click_label("▸ JavaScript");
    term.until_visible("Processes (").await;
    term.click_label("Processes (");
    term.until_visible(&pid).await;
    drop(gate);
    recv(&mut ws).await;
    send(&mut ws, done("end", say("child exited"))).await;
    term.until_visible("Worked for").await;
    term.until_visible("· sampled").await;
    assert!(term.screen().contains(&pid), "{}", term.screen());
    term.type_keys("/quit\r");
    wait_for_exit(term).await
}

/// Physical cells, not text occurrence: the same descriptions at the top of
/// scrollback are not a completion tray. See ui/chat/view/composer.rs.
#[tokio::test]
async fn composer_tray_keeps_two_footer_rows_and_mouse_targets() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = super::pty::launch_terminal(
        dir.path(),
        home.path(),
        &["--auto-providers", "starlark,sql"],
    )
    .await?;
    term.skip_project().await;
    // The footer can survive a loading frame that has no composer buttons.
    term.until_visible("↑ Send").await;
    term.until_visible("? keys").await;
    assert_eq!(term.label_position("Ask ▾"), (25, 7));
    assert_eq!(term.label_position("↑ Send"), (27, 90));
    assert_eq!(term.label_position("? keys"), (29, 4));
    term.type_keys("/");
    term.until_visible("Enter select  ·  Esc close").await;
    assert_eq!(term.label_position("Ask ▾"), (15, 7));
    assert_eq!(term.label_position("↑ Send"), (17, 90));
    assert_eq!(term.label_position("› /help"), (19, 4));
    assert_eq!(term.label_position("1 of "), (27, 4));
    assert_eq!(term.label_position("F4 search"), (28, 4));
    term.type_keys("\x1b[B");
    term.until_visible("2 of ").await;
    assert_eq!(term.label_position("› /usage"), (20, 4));
    term.type_keys("\x1b");
    term.until_gone("Enter select").await;
    term.type_keys("\x7fmouse send");
    term.until_visible("mouse send").await;
    // The mode link may not replace a draft. Dragging off Send or
    // cancelling a gesture with the keyboard must never submit it.
    term.click_label("Auto ·");
    term.until_visible("empty prompt to switch modes").await;
    assert!(term.screen().contains("mouse send"));
    term.type_keys("\x1b");
    term.until_gone("empty prompt to switch modes").await;
    term.until_visible("↑ Send").await;
    term.cancel_drag("↑ Send");
    term.until_visible("mouse sendq7xz").await;
    term.click_label("↑ Send");
    let mut ws = connect(&server).await?;
    assert_eq!(
        self_history(&recv(&mut ws).await)[1]["content"][0]["text"],
        "mouse sendq7xz"
    );
    Ok(())
}

#[tokio::test]
async fn settings_fields_preview_and_provider_popup_share_the_draft() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (_server, mut term) = super::pty::launch_terminal(
        dir.path(),
        home.path(),
        &["--auto-providers", "starlark,sql"],
    )
    .await?;
    term.skip_project().await;
    term.type_keys("/settings\r");
    term.until_visible("JSON · preview").await;
    assert_eq!(term.label_position("Fields · 1 /"), (4, 3));
    assert_eq!(term.label_position("JSON · preview"), (4, 53));
    // Selection replacement is a delete followed by an insertion. Undo
    // once to see the empty (not an invented {}) invalid document, then
    // once more to recover the config and return to the field tree.
    term.type_keys("\t\x01Z\x15");
    term.until_visible("Check settings").await;
    term.until_visible("EOF while parsing a value").await;
    term.type_keys("\x15\t");
    term.until_visible("JSON · preview").await;
    term.until_gone("Check settings").await;
    term.type_keys("\x1b[B\r");
    term.until_visible("Only enable workers you trust").await;
    term.until_visible("7 enabled").await;
    term.type_keys(" ");
    term.until_visible("6 enabled").await;
    term.type_keys("\x1b");
    term.until_gone("6 enabled").await;
    term.type_keys("\r");
    term.until_visible("7 enabled").await;
    term.type_keys("\x1b");
    term.until_gone("7 enabled").await;
    term.type_keys("\x1b");
    term.until_visible("Ask anything").await;
    term.type_keys("/quit\r");
    wait_for_exit(term).await?;
    Ok(())
}

// Replay the same keyboard bytes on each host. Check the actual submitted
// text: a convincing selection colour alone doesn't prove replacement.
#[tokio::test]
async fn composer_editing_shortcuts_replace_select_undo_and_submit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("\x1b[200~first line\nsecond line\x1b[201~");
    term.until_visible("second line").await;
    term.type_keys("\x01\x1b[200~alpha beta\x1b[201~");
    term.until_visible("alpha beta").await;
    // Ctrl+W/U/R/Y: delete word, undo, redo, paste from the yank buffer.
    term.type_keys("\x17\x15\x12\x19!");
    term.until_visible("beta!").await;
    assert!(!term.screen().contains("first line"));
    // Ctrl+B, Ctrl+D, Shift+Left replace the last 'a' with 'Z'.
    term.type_keys("\x02\x04\x1b[1;2DZ\r");
    let mut ws = connect(&server).await?;
    assert_eq!(
        self_history(&recv(&mut ws).await)[1]["content"][0]["text"],
        "alpha betZ"
    );
    send(&mut ws, done("answer", say("keyboard verified"))).await;
    term.until_visible("keyboard verified").await;
    term.type_keys("\x11");
    wait_for_exit(term).await
}

#[tokio::test]
async fn composer_selection_dismisses_slash_and_escape_keeps_draft() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("/he");
    term.until_visible("Show commands and keys").await;
    term.type_keys("\x01");
    term.until_gone("Show commands and keys").await;
    term.type_keys("draft");
    term.until_visible("draft").await;
    term.toggle_selection("\x01", "draft").await;
    term.toggle_selection("\x1b", "draft").await;
    term.type_keys("!\r");
    let mut ws = connect(&server).await?;
    assert_eq!(
        self_history(&recv(&mut ws).await)[1]["content"][0]["text"],
        "draft!"
    );
    send(&mut ws, done("answer", say("selection verified"))).await;
    term.until_visible("selection verified").await;
    term.type_keys("\x11");
    wait_for_exit(term).await
}

#[tokio::test]
async fn worksheet_click_edits_at_the_caret_and_success_yanks_the_cell() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (_server, mut term) =
        super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "starlark"]).await?;
    term.skip_project().await;
    term.type_keys("/code\r");
    term.until_visible("Run cell").await;
    term.type_keys("worksheet_value = 4 * 7");
    term.until_visible("4 * 7").await;
    term.click_label("4 * 7");
    term.type_keys("\x046"); // Ctrl+D deletes the 4, not the end of the draft.
    term.until_visible("worksheet_value = 6 * 7").await;
    term.click_label("Run cell");
    term.until_visible("int = 42").await;
    term.until_visible("Evaluate a cell").await;
    term.type_keys("\x19 + 1");
    term.until_visible("worksheet_value = 6 * 7 + 1").await;
    term.type_keys("\x1b");
    term.until_visible("Ask anything").await;
    term.type_keys("\x11");
    wait_for_exit(term).await
}
