use super::websocket::{PROBE_AFTER, send_frame};
use futures_util::{SinkExt, StreamExt};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::auth::Auth;
use serde_json::json;
#[test]
fn transient_incremental_rejections_only_retry_before_generation() {
    for status in [429, 503] {
        for (first, output, retry) in [(true, 0, true), (false, 0, false), (true, 1, false)] {
            let mut t = Transport::default();
            t.rejection(
                &json!({"status":status,"response":{"usage":{"output_tokens":output}}}),
                first,
                false,
            );
            assert_eq!(t.rejected, retry);
        }
    }
}
#[test]
fn credential_failure_with_id_only_retries_before_generation() {
    for (first, output, retry) in [(true, 0, true), (false, 0, false), (true, 1, false)] {
        let mut t = Transport::default();
        let e = json!({"type":"response.failed","response":{"id":"r","status":"failed",
            "usage":{"output_tokens":output},"error":{"code":"token_expired"}}});
        t.rejection(&e, first, false);
        assert_eq!(t.rejected, retry);
        assert_eq!(t.refresh_reason.is_some(), retry);
    }
}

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
            let (stream, _) = listener
                .accept()
                .await
                .expect("failed to accept tcp connection");
            let mut ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("failed to accept websocket handshake");
            let frame = ws
                .next()
                .await
                .expect("expected next websocket frame")
                .expect("websocket frame error");
            let body: Value =
                serde_json::from_str(frame.to_text().expect("websocket frame should be text"))
                    .expect("websocket frame should be valid JSON");
            assert_eq!(body["input"][0]["content"][0]["text"], expected);
            assert_eq!(body["type"], "response.create");
            assert!(body.get("stream").is_none());
            ws.send(Message::text(
                json!({"type":"response.completed","response":{"id":expected}}).to_string(),
            ))
            .await
            .expect("failed to send websocket completion");
            ws.close(None).await.expect("failed to close websocket");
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
        t.socket
            .as_mut()
            .expect("active websocket should be present")
            .1 -= PROBE_AFTER;
    }
    server.await?;
    Ok(())
}

#[tokio::test]
async fn h2_stream_delivers_deltas_and_leaves_input_queued() {
    use axum::{Json, Router, http::Version, routing::post};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind loopback listener");
    let base = format!(
        "http://{}",
        l.local_addr().expect("listener should have local address")
    );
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
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let mut s =
        Settings::new(dir.path().into(), base, Auth::Api, None).expect("failed to create settings");
    s.chatgpt_websocket = false;
    s.http = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .expect("failed to build HTTP/2 client");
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
        .expect("HTTP/2 stream request should succeed");
    assert_eq!(r[0].response["id"], "ok");
    let Event::FirstResponse(first) = rx.try_recv().expect("missing first response event") else {
        panic!("missing header timing")
    };
    assert!(matches!(rx.try_recv(),Ok(Event::Text(s)) if s=="hello"));
    let Event::Response {
        elapsed,
        ttft: Some(ttft),
        bytes,
    } = rx.try_recv().expect("missing response timing event")
    else {
        panic!("missing response timing")
    };
    assert!(first.as_secs_f32() <= ttft && ttft <= elapsed.as_secs_f32() && bytes > 0);
    assert_eq!(c.queued(), ["followup"]);
    server.abort();
}

#[tokio::test]
async fn chatgpt_falls_back_once_per_route_before_submission() -> Result<()> {
    use axum::{Json, Router, http::StatusCode, routing::get};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let mut settings = Settings::new(
        dir.path().into(),
        format!("http://{}", listener.local_addr()?),
        Auth::Api,
        None,
    )?;
    settings.http = http_builder().http2_prior_knowledge().build()?;
    let upgrades = Arc::new(AtomicUsize::new(0));
    let count = upgrades.clone();
    let app = Router::new().route(
        "/responses",
        get(move || async move {
            count.fetch_add(1, Ordering::SeqCst);
            StatusCode::UPGRADE_REQUIRED
        })
        .post(|Json(body): Json<Value>| async move {
            assert_eq!(body["stream"], true);
            assert!(body.get("type").is_none());
            assert!(body.get("previous_response_id").is_none());
            format!(
                "data: {}\n\n",
                json!({"type":"response.completed","response":{"id":"ok"}})
            )
        }),
    );
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let mut t = Transport::default();
    let (c, _) = Control::new();
    for (token, expected) in [("fake", 1), ("fake", 1), ("new", 2)] {
        let body = Request::summary("id".into(), "model".into(), "low".into(), "hello".into());
        let r = timeout(
            Duration::from_secs(5),
            t.request(&settings, true, token, body, &c),
        )
        .await??;
        assert_eq!(r[0].response["id"], "ok");
        assert_eq!(upgrades.load(Ordering::SeqCst), expected);
        assert!(t.http_fallback && t.status.is_none());
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn chatgpt_never_falls_back_after_submission() -> Result<()> {
    check_disconnect(false).await?;
    check_disconnect(true).await
}

async fn check_disconnect(streaming: bool) -> Result<()> {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let settings = Settings::new(
        dir.path().into(),
        format!("http://{}", listener.local_addr()?),
        Auth::Api,
        None,
    )?;
    let server = tokio::spawn(async move {
        let mut ws = tokio_tungstenite::accept_async(listener.accept().await?.0).await?;
        let frame = ws.next().await.context("missing submission")??;
        let body: Value = serde_json::from_str(frame.to_text()?)?;
        assert_eq!(body["type"], "response.create");
        assert!(body.get("stream_id").is_none());
        if streaming {
            for event in [
                json!({"type":"response.created","response":{"id":"private-id"}}),
                json!({"type":"response.output_text.delta","delta":"private-text"}),
                json!({"type":"private-event"}),
            ] {
                ws.send(Message::text(event.to_string())).await?;
            }
            ws.close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "private-reason".into(),
            }))
            .await?;
        } else {
            ws.close(None).await?;
        }
        Ok::<_, anyhow::Error>(listener)
    });
    let mut t = Transport::default();
    let body = Request::summary("id".into(), "model".into(), "low".into(), "hello".into());
    let result = timeout(
        Duration::from_secs(5),
        t.request(&settings, true, "fake", body, &Control::new().0),
    )
    .await?;
    let error = result.err().context("expected disconnect")?;
    assert!(error.is::<WebSocketClosed>());
    let message = error.to_string();
    if streaming {
        assert!(message.starts_with("WebSocket closed (code 1000); phase=streaming"));
        assert!(message.contains("events=3 last_progress=delta progress_gap_ms="));
    } else {
        assert!(message.starts_with("WebSocket closed; phase=waiting"));
        assert!(message.contains("events=0 last_progress=none"));
    }
    assert!(message.contains("source=close_frame request_ms="));
    assert!(!message.contains("private-"));
    assert!(!t.cache_miss && t.socket.is_none());
    assert!(!t.http_fallback && !t.rejected);
    server.await??;
    Ok(())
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
    settings.chatgpt_websocket = false;
    settings.http = reqwest::Client::builder().http2_prior_knowledge().build()?;
    let mut transport = Transport::default();
    for stage in ["early", "late"] {
        settings.base = format!("{base}/{stage}");
        let request = Request::summary("test".into(), "model".into(), "low".into(), "input".into());
        let err = transport
            .request(&settings, true, "fake", request, &Control::new().0)
            .await
            .err()
            .expect("overflow request should fail");
        assert!(err.to_string().contains("context_length_exceeded"));
        assert_eq!(transport.rejected, stage == "early");
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn h2_client_multiplexes_concurrent_and_sequential_requests_on_one_connection() -> Result<()>
{
    use axum::{Router, http::Version, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Barrier;

    struct CountingListener {
        inner: tokio::net::TcpListener,
        accepts: Arc<AtomicUsize>,
    }
    impl axum::serve::Listener for CountingListener {
        type Io = tokio::net::TcpStream;
        type Addr = std::net::SocketAddr;
        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            let pair = self
                .inner
                .accept()
                .await
                .expect("failed to accept tcp connection");
            self.accepts.fetch_add(1, Ordering::SeqCst);
            pair
        }
        fn local_addr(&self) -> std::io::Result<Self::Addr> {
            self.inner.local_addr()
        }
    }

    let inner = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", inner.local_addr()?);
    let accepts = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(2));
    let gate = barrier.clone();
    let app = Router::new().route(
        "/responses",
        post(move |v: Version, axum::Json(body): axum::Json<Value>| {
            let gate = gate.clone();
            async move {
                assert_eq!(v, Version::HTTP_2);
                let id = body["input"][0]["content"][0]["text"]
                    .as_str()
                    .unwrap_or("x")
                    .to_owned();
                if id != "third" {
                    gate.wait().await;
                }
                format!(
                    "data: {}\n\n",
                    json!({"type":"response.completed","response":{"id":id}})
                )
            }
        }),
    );
    let server = tokio::spawn(
        axum::serve(
            CountingListener {
                inner,
                accepts: accepts.clone(),
            },
            app,
        )
        .into_future(),
    );
    let dir = tempfile::tempdir()?;
    let mut settings = Settings::new(dir.path().into(), base, Auth::Api, None)?;
    settings.chatgpt_websocket = false;
    settings.http = http_builder().http2_prior_knowledge().build()?;

    let send = |id: &str| {
        let settings = settings.clone();
        let id = id.to_owned();
        async move {
            let mut t = Transport::default();
            let (c, _) = Control::new();
            let req = Request::summary("s".into(), "model".into(), "low".into(), id.clone());
            let r = t.request(&settings, true, "fake", req, &c).await?;
            assert_eq!(r[0].response["id"], id);
            Ok::<_, anyhow::Error>(())
        }
    };
    // Warm the single H2 connection, then verify two simultaneous requests
    // multiplex over it without opening a second TCP connection.
    send("third").await?;
    tokio::try_join!(send("first"), send("second"))?;
    assert_eq!(accepts.load(Ordering::SeqCst), 1);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn premature_http_end_distinguishes_done_eof_and_truncated_frame() -> Result<()> {
    use axum::{Router, routing::post};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let cases = [
        ("done", "data: [DONE]\n\n", "[DONE]"),
        ("end", "", "EOF"),
        (
            "partial",
            "data: {\"type\":\"response.completed\"}\n",
            "EOF during an SSE frame",
        ),
    ];
    let mut app = Router::new();
    for (path, tail, _) in cases {
        app = app.route(&format!("/{path}/responses"), post(move || async move {
            format!("data: {{\"type\":\"response.output_text.delta\",\"delta\":\"private\"}}\n\n{tail}")
        }));
    }
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let dir = tempfile::tempdir()?;
    let mut settings = Settings::new(dir.path().into(), base.clone(), Auth::Api, None)?;
    settings.chatgpt_websocket = false;
    settings.http = reqwest::Client::builder().http2_prior_knowledge().build()?;
    for (path, _, reason) in cases {
        settings.base = format!("{base}/{path}");
        let mut transport = Transport::default();
        let request = Request::summary("test".into(), "model".into(), "low".into(), "input".into());
        let err = transport
            .request(&settings, true, "fake", request, &Control::new().0)
            .await
            .err()
            .expect("incomplete response");
        assert_eq!(
            err.to_string(),
            format!("HTTP stream ended without response.completed ({reason}; events received: 1)")
        );
        assert!(!transport.rejected);
        assert_eq!(
            matches!(transport.transient, Some(Transient::StreamInterrupted)),
            path != "done"
        );
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn empty_upgrade_failure_is_not_a_transcript_rejection() -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let home = tempfile::tempdir()?;
    let settings = Settings::new(
        home.path().into(),
        format!("http://{}", listener.local_addr()?),
        Auth::Api,
        None,
    )?;
    let server = tokio::spawn(
        axum::serve(
            listener,
            axum::Router::new().route(
                "/responses",
                axum::routing::get(|| async { axum::http::StatusCode::BAD_REQUEST }),
            ),
        )
        .into_future(),
    );
    let mut t = Transport::default();
    let body = Request::summary("id".into(), "model".into(), "low".into(), "hello".into());
    let (c, _) = Control::new();
    let r = t.request(&settings, false, "fake", body, &c).await;
    server.abort();
    assert!(r.is_err() && t.upgrade_failed && t.status == Some(400));
    Ok(())
}

#[tokio::test]
async fn http_retry_after_does_not_follow_the_next_request() -> Result<()> {
    use axum::{Router, http::StatusCode, routing::post};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let app = Router::new()
        .route(
            "/busy/responses",
            post(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [("retry-after", "17")],
                    "busy",
                )
            }),
        )
        .route(
            "/quota/responses",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    axum::Json(json!({"error":{"code":"insufficient_quota"}})),
                )
            }),
        );
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let dir = tempfile::tempdir()?;
    let mut settings = Settings::new(dir.path().into(), base.clone(), Auth::Api, None)?;
    settings.chatgpt_websocket = false;
    settings.http = http_builder().http2_prior_knowledge().build()?;
    let mut t = Transport::default();
    for path in ["busy", "quota"] {
        settings.base = format!("{base}/{path}");
        let req = Request::summary("s".into(), "m".into(), "low".into(), "text".into());
        assert!(
            t.request(&settings, true, "fake", req, &Control::new().0)
                .await
                .is_err()
        );
        if path == "busy" {
            assert!(
                matches!(t.transient, Some(Transient::Rejected{status:503, after:Some(d)}) if d == Duration::from_secs(17))
            );
        } else {
            assert_eq!(t.status, Some(429));
            assert!(t.transient.is_none());
        }
    }
    server.abort();
    Ok(())
}

#[test]
fn submission_budget_scales_with_request_size() {
    assert_eq!(submission_budget(FIRST, 19 << 20), Duration::from_secs(139));
    assert_eq!(submission_budget(WRITE, 0), WRITE);
    assert_eq!(submission_budget(WRITE, 1), WRITE + Duration::from_secs(1));
    assert_eq!(
        submission_budget(WRITE, 1 << 20),
        WRITE + Duration::from_secs(1)
    );
    assert_eq!(
        submission_budget(WRITE, (1 << 20) + 1),
        WRITE + Duration::from_secs(2)
    );
    assert_eq!(submission_budget(WRITE, 19 << 20), Duration::from_secs(49));
}

#[tokio::test(start_paused = true)]
async fn blocked_websocket_writes_report_only_local_diagnostics() {
    use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};
    for phase in ["submit", "steer"] {
        // A single byte cannot hold a frame. Keep the other end open but unread.
        let (client, _peer) = tokio::io::duplex(1);
        let mut ws = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let opened = Instant::now() - Duration::from_secs(10);
        let error = send_frame(
            &mut ws,
            "private".into(),
            phase,
            true,
            opened,
            Some(Duration::from_secs(2)),
        )
        .await
        .expect_err("blocked write must time out");
        assert_eq!(
            error.to_string(),
            format!(
                "Model submission timed out; outcome unknown; phase={phase} request_bytes=7 incremental=true reused=true idle_ms=2000 socket_age_ms=41000 submit_ms=31000 budget_ms=31000"
            )
        );
    }
}

#[tokio::test]
async fn stalled_http_headers_report_unknown_outcome_without_retry() -> Result<()> {
    use axum::{Json, Router, routing::post};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let app = Router::new().route(
        "/responses",
        post(|Json(_): Json<Value>| async {
            // Leave time running for the real handshake. Once the full body has
            // arrived, withhold headers and let Tokio advance to the deadline.
            tokio::time::pause();
            std::future::pending::<()>().await
        }),
    );
    let dir = tempfile::tempdir()?;
    let mut settings = Settings::new(dir.path().into(), base, Auth::Api, None)?;
    settings.chatgpt_websocket = false;
    settings.http = reqwest::Client::builder()
        .no_proxy()
        .http2_prior_knowledge()
        .build()?;
    let mut t = Transport::default();
    let req = Request::summary("s".into(), "m".into(), "low".into(), "private".into());
    let (c, _rx) = Control::new();
    let result = tokio::select! {
        r = t.request(&settings, true, "fake", req, &c) => r,
        _ = axum::serve(listener, app).into_future() => anyhow::bail!("server exited early"),
    };
    let error = result.err().context("expected HTTP submission timeout")?;
    assert!(error.is::<SubmissionTimeout>(), "{error:#}");
    let message = error.to_string();
    assert!(message.contains(&format!(
        "transport=http2 request_bytes={}",
        t.request_bytes
    )));
    assert!(message.contains("budget_ms=121000"));
    assert!(!message.contains("private"));
    assert!(!t.rejected && t.transient.is_none());
    Ok(())
}
