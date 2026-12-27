//! End-to-end: the actual CLI, JSON-RPC pipes, loopback Responses, and local tools.
#[path = "../common/barrier.rs"]
mod barrier;
mod compaction;
mod edits;
#[path = "../common/host.rs"]
mod host;
#[path = "../common/marker.rs"]
mod marker;
mod mcp;
mod notebook;
#[path = "../common/pty.rs"]
mod pty;
mod reconnect;
mod responses;
mod sessions;
mod stored;

use futures_util::{SinkExt, StreamExt};
use marker::wait_for_file;
use serde_json::{Value, json};
use std::{path::Path, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{TcpListener, TcpStream},
    process::{Child, ChildStdout, Command},
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

struct Peer {
    child: Child,
    reader: Lines<BufReader<ChildStdout>>,
    updates: Vec<Value>,
}
impl Peer {
    fn start(root: &Path, server: &TcpListener) -> Self {
        Self::launch(
            root,
            root.join("home").as_path(),
            server,
            &["--tool", "bash"],
        )
    }
    fn launch(root: &Path, home: &Path, server: &TcpListener, args: &[&str]) -> Self {
        Self::launch_with_stderr(root, home, server, args, Stdio::inherit())
    }
    fn launch_with_stderr(
        root: &Path,
        home: &Path,
        server: &TcpListener,
        args: &[&str],
        stderr: Stdio,
    ) -> Self {
        Self::with_memory(root, home, server, args, stderr, "self")
    }
    fn with_memory(
        root: &Path,
        home: &Path,
        server: &TcpListener,
        args: &[&str],
        stderr: Stdio,
        memory: &str,
    ) -> Self {
        Self::from_executable(
            crate::host::executable(),
            root,
            home,
            server,
            args,
            stderr,
            memory,
        )
    }
    fn from_executable(
        executable: &str,
        root: &Path,
        home: &Path,
        server: &TcpListener,
        args: &[&str],
        stderr: Stdio,
        memory: &str,
    ) -> Self {
        let mut child = Command::new(executable)
            .current_dir(root)
            .env(
                "FREEHANDS_TEST_PROBE",
                std::env::current_exe().expect("test binary"),
            )
            .env("FREEHANDS_HOME", home)
            .args(args)
            .env_remove("FREEHANDS_PEERING")
            .env_remove("FREEHANDS_TOOL")
            .env_remove("FREEHANDS_AUTO_PROVIDERS")
            .env_remove("FREEHANDS_SELF_CONTINUATION")
            .env("OPENAI_API_KEY", "dummy")
            .env(
                "OPENAI_BASE_URL",
                format!(
                    "http://{}/v1",
                    server
                        .local_addr()
                        .expect("mock server should have a local address")
                ),
            )
            .args(["--auth", "api", "--memory", memory, "acp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()
            .expect("failed to spawn freehands acp child");
        let reader =
            BufReader::new(child.stdout.take().expect("child stdout should be piped")).lines();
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
            .expect("child stdin should be piped")
            .write_all(format!("{line}\n").as_bytes())
            .await
            .expect("failed to write JSON-RPC line to child stdin");
    }
    async fn read(&mut self) -> Value {
        let line = self
            .reader
            .next_line()
            .await
            .expect("failed to read ACP stdout line")
            .expect("unexpected ACP EOF");
        let msg: Value = serde_json::from_str(&line).expect("ACP stdout line should be valid JSON");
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
        r["result"]["sessionId"]
            .as_str()
            .expect("session/new result should contain string sessionId")
            .to_owned()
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
            self.child
                .wait()
                .await
                .expect("failed to wait for ACP child")
                .success()
        );
    }
}
type Ws = WebSocketStream<TcpStream>;
async fn accept(server: &TcpListener) -> Ws {
    let (stream, _) = server
        .accept()
        .await
        .expect("failed to accept mock WebSocket TCP connection");
    accept_async(stream)
        .await
        .expect("failed to complete mock WebSocket handshake")
}
async fn request(ws: &mut Ws) -> Value {
    let msg = ws
        .next()
        .await
        .expect("WebSocket stream closed unexpectedly")
        .expect("failed to read WebSocket message");
    serde_json::from_str(msg.to_text().expect("WebSocket frame should be text"))
        .expect("WebSocket text frame should be valid JSON")
}
async fn send(ws: &mut Ws, event: Value) {
    ws.send(Message::text(event.to_string()))
        .await
        .expect("failed to send mock WebSocket event");
}
async fn finish(ws: &mut Ws, text: &str) {
    send(ws,json!({"type":"response.completed","response":{"id":uuid::Uuid::new_v4().to_string(),"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}]}})).await;
}
async fn bash(ws: &mut Ws, command: &str) {
    let args = json!({"action":"eval","code":command,"description":"example"});
    send(ws,json!({"type":"response.completed","response":{"id":uuid::Uuid::new_v4().to_string(),"output":[{"type":"function_call","name":"bash","call_id":uuid::Uuid::new_v4().to_string(),"arguments":args.to_string()}]}})).await;
}
async fn setup() -> (tempfile::TempDir, TcpListener, Peer) {
    let root = tempfile::tempdir().expect("failed to create temp test dir");
    let server = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind loopback test listener");
    let peer = Peer::start(root.path(), &server);
    (root, server, peer)
}
