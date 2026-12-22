use super::*;

fn bash_path() -> std::path::PathBuf {
    std::env::var_os("FREEHANDS_BASH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            // Like the product, use Git Bash rather than a WindowsApps or
            // System32 WSL launcher, which can start outside the fixture.
            #[cfg(windows)]
            if let Ok(git) = which::which("git")
                && let Some(root) = git.parent().and_then(Path::parent)
            {
                let bash = root.join("bin/bash.exe");
                if bash.is_file() {
                    return bash;
                }
            }
            which::which("bash").expect("bash should be on PATH")
        })
}
fn cli() -> String {
    format!(
        "'{}'",
        env!("CARGO_BIN_EXE_freehands")
            .replace(std::path::MAIN_SEPARATOR, "/")
            .replace(char::from(39), r#"'"'"'"#)
    )
}
#[tokio::test]
async fn editor_stdio_servers_are_literal_private_reusable_and_not_restored() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let script = r#"
    echo started >> launches
    while IFS= read -r line; do
      [[ "$line" =~ \"id\":([0-9]+) ]] || continue
      id=${BASH_REMATCH[1]}
      if [[ "$line" == *'"initialize"'* ]]; then
        result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"sample","version":"1"}}'
      else
        [[ "$LITERAL" == '${NO_EXPANSION}' ]] || exit 1
        result='{"tools":[{"name":"sample_tool","inputSchema":{"type":"object"}}]}'
      fi
      echo '{"jsonrpc":"2.0","id":'"$id"',"result":'"$result"'}'
    done
    "#;
    let bash_path = bash_path();
    let spec = json!({"name":"editor","command":bash_path,"args":["-c",script],"env":[{"name":"LITERAL","value":"${NO_EXPANSION}"}]});
    let id = peer.new_session(root.path(), json!([spec])).await;
    peer.ask(3, &id).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert!(
        !first["input"][0]["content"][0]["text"]
            .as_str()
            .expect("instructions should be a string")
            .contains("[editor]")
    );
    assert!(first["input"][1].to_string().contains("[editor]"));
    assert!(!first.to_string().contains("NO_EXPANSION"));
    let command = format!("{} mcp tools editor", cli());
    bash(
        &mut ws,
        &format!("{} mcp list && {command} && {command}", cli()),
    )
    .await;
    let next = request(&mut ws).await;
    assert!(next["previous_response_id"].is_string());
    let input = next["input"].as_array().expect("request input");
    assert!(!input.contains(&first["input"][1]));
    assert_eq!(input[0]["type"], "function_call_output");
    let result = input[0]["output"]
        .as_str()
        .expect("function_call_output should have string output");
    assert!(result.starts_with("editor"), "{result}");
    assert_eq!(result.matches("sample_tool").count(), 2, "{result}");
    finish(&mut ws, "ok").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert_eq!(
        std::fs::read_to_string(root.path().join("launches"))
            .expect("failed to read launches file")
            .lines()
            .count(),
        1
    );
    let home = root.path().join("home");
    for file in std::fs::read_dir(home.join("sessions").join(&id))
        .expect("failed to read session directory")
        .flatten()
    {
        if file.path().is_file() {
            assert!(
                !std::fs::read_to_string(file.path())
                    .expect("failed to read session file")
                    .contains("NO_EXPANSION")
            );
        }
    }
    std::fs::write(
        home.join("config.json"),
        r#"{"mcp_servers":{"editor":{"command":"not_a_real_command"}}}"#,
    )
    .expect("failed to write test config.json");
    let mut peer = Peer::start(root.path(), &server);
    peer.init().await;
    peer.send(
        4,
        "session/load",
        json!({"sessionId":id,"cwd":root.path(),"mcpServers":[]}),
    )
    .await;
    assert_eq!(
        peer.reply(4).await["result"]["configOptions"][0]["id"],
        "model"
    );
    peer.ask(5, &id).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    bash(&mut ws, &command).await;
    assert!(
        request(&mut ws)
            .await
            .to_string()
            .contains("Editor MCP server disconnected")
    );
    finish(&mut ws, "ok").await;
    peer.reply(5).await;
    peer.close().await;
}

#[tokio::test]
async fn http_session_credentials_stay_isolated_and_literal() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    let endpoint = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind loopback MCP listener");
    let url = format!(
        "http://{}/mcp",
        endpoint
            .local_addr()
            .expect("MCP listener should have a local address")
    );
    let app = Router::new().route(
        "/mcp",
        post(|headers: HeaderMap, Json(req): Json<Value>| async move {
            let name = match headers.get("x-editor").and_then(|v| v.to_str().ok()) {
                Some("${EDITOR_A}") => "first",
                Some("${EDITOR_B}") => "second",
                _ => return StatusCode::UNAUTHORIZED.into_response(),
            };
            let result = match req["method"]
                .as_str()
                .expect("MCP request should have string method")
            {
                "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"local","version":"1"}}),
                "tools/call" => json!({"content":[{"type":"text","text":name}]}),
                _ => return StatusCode::ACCEPTED.into_response(),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result})).into_response()
        }),
    );
    let http = tokio::spawn(async move {
        axum::serve(endpoint, app)
            .await
            .expect("mock MCP HTTP server failed");
    });
    for (header, expected) in [("${EDITOR_A}", "first"), ("${EDITOR_B}", "second")] {
        let spec = json!({"type":"http","name":"host","url":url,"headers":[{"name":"x-editor","value":header}]});
        let id = peer.new_session(root.path(), json!([spec])).await;
        peer.ask(3, &id).await;
        let mut ws = accept(&server).await;
        request(&mut ws).await;
        bash(&mut ws, &format!("{} mcp call host test", cli())).await;
        let next = request(&mut ws).await;
        let output = next["input"]
            .as_array()
            .expect("request input should be a JSON array")
            .iter()
            .find(|v| v["type"] == "function_call_output")
            .expect("request input should include function_call_output")["output"]
            .as_str()
            .expect("function_call_output should have string output");
        assert!(output.contains(expected), "{output}");
        assert!(!next.to_string().contains(header));
        finish(&mut ws, "ok").await;
        peer.reply(3).await;
    }
    peer.close().await;
    http.abort();
}

#[tokio::test]
async fn cancelling_an_inflight_mcp_call_drops_that_connection_before_reuse() {
    let (root, server, mut peer) = setup().await;
    peer.init().await;
    // First process deliberately stalls inside tools/call. Only a new
    // connection can answer the second prompt.
    let script = r#"
    while IFS= read -r line; do
      [[ "$line" =~ \"id\":([0-9]+) ]] || continue
      id=${BASH_REMATCH[1]}
      if [[ "$line" == *'"initialize"'* ]]; then
        result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"local","version":"1"}}'
      elif [[ ! -f pending ]]; then
        echo ready > pending
        while read -r ignored; do :; done
        exit 0
      else
        result='{"content":[{"type":"text","text":"new_connection"}]}'
      fi
      echo '{"jsonrpc":"2.0","id":'"$id"',"result":'"$result"'}'
    done
    "#;
    let spec = json!({"name":"local","command":bash_path(),"args":["-c",script],"env":[]});
    let id = peer.new_session(root.path(), json!([spec])).await;
    let command = format!("{} mcp call local test", cli());
    peer.ask(3, &id).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    bash(&mut ws, &command).await;
    timeout(WAIT, async {
        while !root.path().join("pending").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("timed out waiting for pending marker file");
    peer.cancel(&id).await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "cancelled");
    peer.ask(4, &id).await;
    let mut ws = accept(&server).await;
    request(&mut ws).await;
    bash(&mut ws, &command).await;
    assert!(
        request(&mut ws)
            .await
            .to_string()
            .contains("new_connection")
    );
    finish(&mut ws, "done").await;
    assert_eq!(peer.reply(4).await["result"]["stopReason"], "end_turn");
    peer.close().await;
}
