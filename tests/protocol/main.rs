//! Loopback-only Responses tests. Never use a real API key or external service.
mod compaction;
#[path = "../common/host.rs"]
mod host;
mod notebook;
#[path = "../common/pty.rs"]
mod pty;
mod responses;
mod steering;
mod stored;
mod terminal;

use freehands::{
    agent::{Agent, Control},
    auth::{Auth, Settings},
    session::{Mode, Session},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    time::{Duration, timeout},
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

type Socket = WebSocketStream<TcpStream>;
async fn recv(ws: &mut Socket) -> Value {
    let msg = timeout(Duration::from_secs(6), ws.next())
        .await
        .expect("timed out waiting for websocket message")
        .expect("websocket stream closed before message")
        .expect("failed to read websocket frame");
    serde_json::from_str(msg.to_text().expect("websocket message should be text"))
        .expect("websocket message should be valid JSON")
}
// Only full SELF requests have a wire-only developer prefix. Assertions about
// transcript positions should use the remaining items, not count the prefix.
fn self_history(request: &Value) -> &[Value] {
    assert!(request.get("instructions").is_none());
    assert!(request.get("previous_response_id").is_none());
    let input = request["input"].as_array().expect("full SELF input");
    assert_eq!(input[0]["role"], "developer");
    &input[1..]
}
async fn send(ws: &mut Socket, event: Value) {
    ws.send(Message::text(event.to_string()))
        .await
        .expect("failed to send websocket event")
}
fn say(text: &str) -> Value {
    json!([{"type":"message","role":"assistant","id":"msg","content":[{"type":"output_text","text":text}]}])
}
fn done(id: &str, output: Value) -> Value {
    json!({"type":"response.completed","response":{"id":id,"output":output,"usage":{"input_tokens":8,"output_tokens":5,"input_tokens_details":{"cached_tokens":4}}}})
}
async fn setup(mode: Mode) -> (tempfile::TempDir, TcpListener, Agent) {
    let temp = tempfile::tempdir().expect("failed to create temp dir");
    let home = temp.path().join("home");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind loopback listener");
    let url = format!(
        "http://{}/v1",
        listener
            .local_addr()
            .expect("listener should have a local address")
    );
    let settings = Settings::new(home.clone(), url, Auth::Api, Some("test-key".into()))
        .expect("failed to create test settings");
    let s = Session::open(&home, temp.path(), mode, "model".into(), "low".into(), None)
        .expect("failed to open test session");
    (
        temp,
        listener,
        Agent::new(settings, s, "test context".into()),
    )
}
fn tool() -> Value {
    json!([{"type":"function_call","id":"fc_1","call_id":"c1","name":"bash","arguments":json!({"action":"eval","code":"echo hello >> marker; echo output","description":"write once"}).to_string()}])
}
