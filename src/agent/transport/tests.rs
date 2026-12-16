use super::websocket::IDLE_LIMIT;
use futures_util::{SinkExt, StreamExt};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::auth::Auth;
use serde_json::json;
#[tokio::test]
async fn long_idle_reconnects_before_sending_the_next_request() -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let settings = Settings::new(
        dir.path().into(),
        format!("http://{}", listener.local_addr()?),
        Auth::Api,
        None,
    )?;
    let server = tokio::spawn(async move {
        for expected in ["first", "next"] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let frame = ws.next().await.unwrap().unwrap();
            let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(body["input"][0]["content"][0]["text"], expected);
            assert_eq!(body["type"], "response.create");
            assert!(body.get("stream").is_none());
            ws.send(Message::text(
                json!({"type":"response.completed","response":{"id":expected}}).to_string(),
            ))
            .await
            .unwrap();
            ws.close(None).await.unwrap();
        }
    });
    let mut t = Transport::default();
    let (control, _) = Control::new();
    for input in ["first", "next"] {
        let body = Request::summary("test".into(), "model".into(), "low".into(), input.into());
        let r = timeout(
            Duration::from_secs(5),
            t.request(&settings, false, "fake", body, &control),
        )
        .await??;
        assert_eq!(r[0].response["id"], input);
        t.socket.as_mut().unwrap().1 -= IDLE_LIMIT;
    }
    server.await?;
    Ok(())
}

#[tokio::test]
async fn h2_stream_delivers_deltas_and_leaves_input_queued() {
    use axum::{Json, Router, http::Version, routing::post};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = Router::new().route(
        "/responses",
        post(|v: Version, Json(body): Json<Value>| async move {
            assert_eq!(v, Version::HTTP_2);
            assert_eq!(body["stream"], true);
            assert_eq!(body["store"], false);
            format!(
                "data: {}\n\ndata: {}\n\n",
                json!({"type":"response.output_text.delta","delta":"hello"}),
                json!({"type":"response.completed","response":{"id":"ok"}})
            )
        }),
    );
    let server = tokio::spawn(axum::serve(l, app).into_future());
    let dir = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dir.path().into(), base, Auth::Api, None).unwrap();
    s.http = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .unwrap();
    let (c, mut rx) = Control::new();
    c.enqueue("followup".into());
    let r = Transport::default()
        .request(
            &s,
            true,
            "fake",
            Request::summary("id".into(), "model".into(), "low".into(), "hello".into()),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r[0].response["id"], "ok");
    let Event::FirstResponse(first) = rx.try_recv().unwrap() else {
        panic!("missing header timing")
    };
    assert!(matches!(rx.try_recv(),Ok(Event::Text(s)) if s=="hello"));
    let Event::Response {
        elapsed,
        ttft: Some(ttft),
        bytes,
    } = rx.try_recv().unwrap()
    else {
        panic!("missing response timing")
    };
    assert!(first.as_secs_f32() <= ttft && ttft <= elapsed.as_secs_f32() && bytes > 0);
    assert_eq!(c.queued(), ["followup"]);
    server.abort();
}

mod continuation;
mod reference;

#[tokio::test]
async fn streamed_http_overflow_is_recoverable_only_before_progress() -> Result<()> {
    use axum::{Router, routing::post};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", l.local_addr()?);
    let failure = json!({"type":"response.failed","response":{"id":"r","status":"failed","output":[],"error":{"code":"context_length_exceeded"}}});
    let start = json!({"type":"response.created","response":{"id":"r"}});
    let early = format!(
        "data: {failure}

"
    );
    let late = format!(
        "data: {start}

{early}"
    );
    let app = Router::new()
        .route("/early/responses", post(move || async move { early }))
        .route("/late/responses", post(move || async move { late }));
    let server = tokio::spawn(axum::serve(l, app).into_future());
    let dir = tempfile::tempdir()?;
    let mut settings = Settings::new(dir.path().into(), base.clone(), Auth::Api, None)?;
    settings.http = reqwest::Client::builder().http2_prior_knowledge().build()?;
    let mut transport = Transport::default();
    for stage in ["early", "late"] {
        settings.base = format!("{base}/{stage}");
        let request = Request::summary("test".into(), "model".into(), "low".into(), "input".into());
        let err = transport
            .request(&settings, true, "fake", request, &Control::new().0)
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("context_length_exceeded"));
        assert_eq!(transport.rejected, stage == "early");
    }
    server.abort();
    Ok(())
}
