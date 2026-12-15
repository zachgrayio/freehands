//! Loopback-only Responses tests. Never use a real API key or external service.
use freehand::{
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
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
async fn send(ws: &mut Socket, event: Value) {
    ws.send(Message::text(event.to_string())).await.unwrap()
}
fn done(id: &str, output: Value) -> Value {
    json!({"type":"response.completed","response":{"id":id,"output":output,"usage":{"input_tokens":8,"output_tokens":5,"input_tokens_details":{"cached_tokens":4}}}})
}
async fn setup(mode: Mode) -> (tempfile::TempDir, TcpListener, Agent) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let settings = Settings::new(home.clone(), url, Auth::Api, Some("test-key".into())).unwrap();
    let s = Session::open(&home, temp.path(), mode, "model".into(), "low".into(), None).unwrap();
    (
        temp,
        listener,
        Agent::new(settings, s, "test context".into()),
    )
}
fn tool() -> Value {
    json!([{"type":"function_call","id":"fc_1","call_id":"c1","name":"bash","arguments":json!({"command":"echo hello >> marker; echo output","description":"write once"}).to_string()}])
}
async fn steer(ws: &mut Socket) {
    let body = recv(ws).await;
    assert_eq!(body["type"], "response.create");
    assert!(body.get("stream").is_none());
    assert_eq!(body["input"][0]["role"], "developer");
    send(
        ws,
        json!({"type":"response.created","response":{"id":"r1"}}),
    )
    .await;
    assert_eq!(
        recv(ws).await,
        json!({"type":"response.steer","previous_response_id":"r1","input":"change"})
    );
    send(
        ws,
        json!({"type":"response.steer.accepted","steer":{"id":"s1","previous_response_id":"r1"}}),
    )
    .await;
}
#[tokio::test]
async fn automatic_successor_commits_once_and_replays_in_order() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws,json!({"type":"response.incomplete","response":{"id":"r1","output":[],"incomplete_details":{"reason":"steered"}}})).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(
            &mut ws,
            done(
                "r2",
                json!([{"type":"message","role":"assistant","id":"msg","content":[]}]),
            ),
        )
        .await;
        let next = recv(&mut ws).await;
        assert_eq!(next["input"].as_array().unwrap().len(), 5);
        assert_eq!(next["input"][2]["content"][0]["text"], "change");
        assert!(next["input"][3].get("id").is_none());
        send(&mut ws, done("r3", json!([]))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    a.turn("next", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.calls, 3);
    assert!(c.queued().is_empty());
}
#[tokio::test]
async fn pending_steer_fills_only_requested_stubs_and_never_repeats_tool() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", tool())).await;
        send(&mut ws,json!({"type":"response.steer.pending","sequence_number":3,"steer":{"id":"s1","previous_response_id":"r1"},"reason":"waiting_for_required_input","required_input":[{"type":"function_call_output","call_id":"c1","name":"bash"}]})).await;
        let b = recv(&mut ws).await;
        assert_eq!(b["previous_response_id"], "r1");
        assert_eq!(b["input"].as_array().unwrap().len(), 1);
        assert_eq!(b["input"][0]["call_id"], "c1");
        assert!(b["input"][0]["output"].as_str().unwrap().contains("output"));
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", json!([]))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "hello"
    );
}
#[tokio::test]
async fn stored_mode_sends_deltas_and_cancellation_restores_clean_id() {
    let (_dir, listener, mut a) = setup(Mode::Api).await;
    let (c, _) = Control::new();
    let stop = c.cancel.clone();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        assert_eq!(recv(&mut ws).await["store"], true);
        send(&mut ws, done("clean", json!([]))).await;
        let second = recv(&mut ws).await;
        assert_eq!(second["input"].as_array().unwrap().len(), 1);
        assert_eq!(second["previous_response_id"], "clean");
        send(&mut ws, done("partial", tool())).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "partial");
        stop.cancel();
    });
    a.turn("first", &c).await.unwrap();
    assert!(a.turn("next", &c).await.is_err());
    server.await.unwrap();
    assert_eq!(a.session.input()["previous_response_id"], "clean");
    assert_eq!(a.session.input()["input"], json!([]));
}
#[tokio::test]
async fn rejection_restores_message_for_followup() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", json!([]))).await;
        send(&mut ws,json!({"type":"response.steer.failed","steer":{"id":"s1","previous_response_id":"r1"},"error":{"code":"successor_creation_failed"}})).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(c.pop().unwrap(), "change");
}
