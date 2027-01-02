//! Integration tests for MCP CLI configuration commands.
#[path = "common/host.rs"]
mod host;
use std::process::Command;
#[test]
fn user_config_roundtrip_preserves_existing_settings() {
    let dir = tempfile::tempdir().expect("failed to create temp test dir");
    let path = dir.path().join("config.json");
    std::fs::write(&path, r#"{"context_window":8192}"#)
        .expect("failed to write initial config.json");
    let run = |args: &[&str]| {
        let out = Command::new(crate::host::executable())
            .arg("--home")
            .arg(dir.path())
            .arg("mcp")
            .args(args)
            .output()
            .expect("failed to execute freehands mcp command");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("command stdout should be valid UTF-8")
    };
    run(&["add", "local", "--", "example", "--arg"]);
    run(&["add", "docs", "--url", "https://example.org/mcp"]);
    assert!(run(&["list"]).contains("docs"));
    run(&["remove", "docs"]);
    assert_eq!(run(&["list"]).trim(), "local");
    assert!(
        std::fs::read_to_string(path)
            .expect("failed to read config.json")
            .contains("8192")
    );
}

/// One fixture for the release executable and the Blood host. The second
/// page must survive name filtering; binary data belongs to the CLI session.
#[tokio::test]
async fn http_tools_page_and_binary_call() -> anyhow::Result<()> {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    use serde_json::{Value, json};
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let config = json!({"mcp_servers":{"demo":{
        "url":format!("http://{}/mcp",listener.local_addr()?),
        "headers":{"x-label":"${FREEHANDS_TEST_LABEL}"}
    }}});
    std::fs::write(root.path().join("config.json"), config.to_string())?;
    let app = Router::new().route("/mcp", post(|headers: HeaderMap, Json(req): Json<Value>| async move {
        if headers.get("x-label").and_then(|v| v.to_str().ok()) != Some("expanded") {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let result = match req["method"].as_str() {
            Some("initialize") => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"demo","version":"1"}}),
            Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
            Some("tools/list") if req["params"]["cursor"].is_null() => json!({"tools":[{"name":"first","inputSchema":{"type":"object"}}],"nextCursor":"another"}),
            Some("tools/list") if req["params"]["cursor"] == "another" => json!({"tools":[{"name":"second","inputSchema":{"type":"object"}}]}),
            Some("tools/call") if req["params"]["name"] == "second" && req["params"]["arguments"]["x"] == 7 => json!({"content":[{"type":"image","data":"AAH/","mimeType":"image/png"}]}),
            _ => return StatusCode::BAD_REQUEST.into_response(),
        };
        Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result})).into_response()
    }));
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let session = root.path().join("session");
    let run = |args: &[&str]| {
        let mut cmd = tokio::process::Command::new(host::executable());
        cmd.arg("--home")
            .arg(root.path())
            .arg("mcp")
            .args(args)
            .env("FREEHANDS_TEST_LABEL", "expanded")
            .env("FREEHANDS_SESSION", &session)
            .env_remove("FREEHANDS_ACP_BRIDGE");
        async move {
            let out = cmd.output().await?;
            anyhow::ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            Ok::<Value, anyhow::Error>(serde_json::from_slice(&out.stdout)?)
        }
    };
    let tool = run(&["tools", "demo", "second"]).await?;
    assert_eq!(tool["name"], "second");
    let data = run(&["call", "demo", "second", r#"{"x":7}"#]).await?;
    let path = std::path::Path::new(data["content"][0]["data"].as_str().expect("output path"));
    assert_eq!(path.parent(), Some(session.join("outputs").as_path()));
    assert_eq!(std::fs::read(path)?, [0, 1, 255]);
    task.abort();
    Ok(())
}

/// A streamable HTTP tool result is complete at the matching message, not
/// at HTTP EOF. Keep the chunked response open until the client goes away.
#[tokio::test]
async fn streamed_call_completes_before_eof() -> anyhow::Result<()> {
    use axum::{Json, Router, body::Body, http::StatusCode, response::IntoResponse, routing::post};
    use futures_util::{StreamExt, stream};
    use serde_json::{Value, json};
    let root = tempfile::tempdir()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/mcp", listener.local_addr()?);
    let config = json!({"mcp_servers":{"demo":{"url":url}}});
    std::fs::write(root.path().join("config.json"), config.to_string())?;
    let app = Router::new().route("/mcp", post(|Json(req): Json<Value>| async move {
        let result = match req["method"].as_str() {
            Some("initialize") => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"demo","version":"1"}}),
            Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
            Some("tools/call") if req["params"]["name"] == "stream" => json!({"content":[{"type":"text","text":"complete"}]}),
            _ => return StatusCode::BAD_REQUEST.into_response(),
        };
        let reply = json!({"jsonrpc":"2.0","id":req["id"],"result":result});
        if req["method"] == "initialize" {
            return Json(reply).into_response();
        }
        let notice = json!({"jsonrpc":"2.0","method":"notifications/message","params":{"level":"info","data":"working"}});
        let frames = [format!(": pulse\r\n\r\ndata: {notice}\r\n\r\nevent: mess"), format!("age\r\ndata: {reply}\r\n"), "\r\n".to_owned()];
        let stream = stream::iter(frames.map(Ok::<_, std::convert::Infallible>)).chain(stream::pending());
        ([("content-type", "text/event-stream; charset=utf-8")], Body::from_stream(stream)).into_response()
    }));
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let out = tokio::process::Command::new(host::executable())
        .arg("--home")
        .arg(root.path())
        .args(["mcp", "call", "demo", "stream", "{}"])
        .env_remove("FREEHANDS_ACP_BRIDGE")
        .output()
        .await?;
    task.abort();
    anyhow::ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reply: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(reply["content"][0]["text"], "complete");
    Ok(())
}
