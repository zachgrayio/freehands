//! End-to-end: the actual CLI, JSON-RPC pipes, loopback Responses, and local Bash.
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{TcpListener, TcpStream},
    process::{Child, ChildStdout, Command},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

const WAIT: Duration = Duration::from_secs(12);
struct Peer {
    child: Child,
    reader: Lines<BufReader<ChildStdout>>,
    updates: Vec<Value>,
}
impl Peer {
    fn start(root: &Path, server: &TcpListener) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freehand"))
            .current_dir(root)
            .env("FREEHAND_HOME", root.join("home"))
            .env("OPENAI_API_KEY", "dummy")
            .env(
                "OPENAI_BASE_URL",
                format!("http://{}/v1", server.local_addr().unwrap()),
            )
            .args(["--auth", "api", "--memory", "self", "acp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            reader,
            updates: vec![],
        }
    }
    async fn write(&mut self, line: &str) {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn read(&mut self) -> Value {
        let line = timeout(WAIT, self.reader.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("unexpected ACP EOF");
        let msg: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(msg["jsonrpc"], "2.0");
        msg
    }
    async fn send(&mut self, id: u32, method: &str, params: Value) {
        self.write(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string())
            .await;
    }
    async fn reply(&mut self, id: u32) -> Value {
        loop {
            let msg = self.read().await;
            if msg["method"] == "session/update" {
                self.updates.push(msg["params"]["update"].clone());
            } else {
                assert_eq!(msg["id"], id, "{msg}");
                return msg;
            }
        }
    }
    async fn init(&mut self) {
        self.send(1, "initialize", json!({"protocolVersion":1}))
            .await;
        let r = self.reply(1).await;
        assert_eq!(r["result"]["agentCapabilities"]["loadSession"], true, "{r}");
    }
    async fn new_session(&mut self, cwd: &Path, servers: Value) -> String {
        self.send(2, "session/new", json!({"cwd":cwd,"mcpServers":servers}))
            .await;
        let r = self.reply(2).await;
        assert!(r.get("error").is_none(), "{r}");
        r["result"]["sessionId"].as_str().unwrap().to_owned()
    }
    async fn ask(&mut self, id: u32, sid: &str) {
        self.send(
            id,
            "session/prompt",
            json!({"sessionId":sid,"prompt":[{"type":"text","text":"task"}]}),
        )
        .await;
    }
    async fn cancel(&mut self, sid: &str) {
        self.write(
            &json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":sid}})
                .to_string(),
        )
        .await;
    }
    async fn close(mut self) {
        drop(self.child.stdin.take());
        assert!(
            timeout(WAIT, self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}
type Ws = WebSocketStream<TcpStream>;
async fn accept(server: &TcpListener) -> Ws {
    timeout(WAIT, async {
        accept_async(server.accept().await.unwrap().0)
            .await
            .unwrap()
    })
    .await
    .unwrap()
}
async fn request(ws: &mut Ws) -> Value {
    let msg = timeout(WAIT, ws.next()).await.unwrap().unwrap().unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
async fn send(ws: &mut Ws, event: Value) {
    ws.send(Message::text(event.to_string())).await.unwrap();
}
async fn finish(ws: &mut Ws, text: &str) {
    send(ws,json!({"type":"response.completed","response":{"id":uuid::Uuid::new_v4().to_string(),"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}]}})).await;
}
async fn bash(ws: &mut Ws, command: &str) {
    let args = json!({"command":command,"description":"example"});
    send(ws,json!({"type":"response.completed","response":{"id":uuid::Uuid::new_v4().to_string(),"output":[{"type":"function_call","name":"bash","call_id":"one","arguments":args.to_string()}]}})).await;
}
async fn setup() -> (tempfile::TempDir, TcpListener, Peer) {
    let root = tempfile::tempdir().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Peer::start(root.path(), &server);
    (root, server, peer)
}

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
    std::fs::write(root.path().join("AGENTS.md"), "UNTRUSTED_PROJECT").unwrap();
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
    assert!(parts[0]["text"].as_str().unwrap().contains("file:///demo"));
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
        .unwrap();
    let end = peer
        .updates
        .iter()
        .find(|v| v["status"] == "completed")
        .unwrap();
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
    assert_eq!(peer.updates.last().unwrap()["content"]["text"], "✓");
    assert_eq!(std::fs::read(root.path().join("marker")).unwrap(), b"x");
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

fn bash_path() -> std::path::PathBuf {
    std::env::var_os("FREEHAND_BASH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| which::which("bash").unwrap())
}
fn cli() -> String {
    format!(
        "'{}'",
        env!("CARGO_BIN_EXE_freehand")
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
    assert!(first["instructions"].as_str().unwrap().contains("[editor]"));
    assert!(!first.to_string().contains("NO_EXPANSION"));
    let command = format!("{} mcp tools editor", cli());
    bash(
        &mut ws,
        &format!("{} mcp list && {command} && {command}", cli()),
    )
    .await;
    let next = request(&mut ws).await;
    let result = next["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["type"] == "function_call_output")
        .unwrap()["output"]
        .as_str()
        .unwrap();
    assert!(result.starts_with("editor"), "{result}");
    assert_eq!(result.matches("sample_tool").count(), 2, "{result}");
    finish(&mut ws, "ok").await;
    assert_eq!(peer.reply(3).await["result"]["stopReason"], "end_turn");
    peer.close().await;
    assert_eq!(
        std::fs::read_to_string(root.path().join("launches"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let home = root.path().join("home");
    for file in std::fs::read_dir(home.join("sessions").join(&id))
        .unwrap()
        .flatten()
    {
        if file.path().is_file() {
            assert!(
                !std::fs::read_to_string(file.path())
                    .unwrap()
                    .contains("NO_EXPANSION")
            );
        }
    }
    std::fs::write(
        home.join("config.json"),
        r#"{"mcp_servers":{"editor":{"command":"not_a_real_command"}}}"#,
    )
    .unwrap();
    let mut peer = Peer::start(root.path(), &server);
    peer.init().await;
    peer.send(
        4,
        "session/load",
        json!({"sessionId":id,"cwd":root.path(),"mcpServers":[]}),
    )
    .await;
    assert_eq!(peer.reply(4).await["result"], json!({}));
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
    let endpoint = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", endpoint.local_addr().unwrap());
    let app=Router::new().route("/mcp",post(|headers:HeaderMap,Json(req):Json<Value>|async move {
        let name=match headers.get("x-editor").and_then(|v|v.to_str().ok()) {
            Some("${EDITOR_A}")=>"first",
            Some("${EDITOR_B}")=>"second",
            _=>return StatusCode::UNAUTHORIZED.into_response(),
        };
        let result=match req["method"].as_str().unwrap(){
            "initialize"=>json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"local","version":"1"}}),
            "tools/call"=>json!({"content":[{"type":"text","text":name}]}),
            _=>return StatusCode::ACCEPTED.into_response(),
        };
        Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result})).into_response()
    }));
    let http = tokio::spawn(async move { axum::serve(endpoint, app).await.unwrap() });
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
            .unwrap()
            .iter()
            .find(|v| v["type"] == "function_call_output")
            .unwrap()["output"]
            .as_str()
            .unwrap();
        assert!(output.contains(expected), "{output}");
        assert!(!next.to_string().contains(header));
        finish(&mut ws, "ok").await;
        peer.reply(3).await;
    }
    peer.close().await;
    http.abort();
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
    .unwrap();
    assert!(events.contains("tool_call"));
    assert!(events.lines().last().unwrap().contains("turn_interrupted"));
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
    .unwrap();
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
