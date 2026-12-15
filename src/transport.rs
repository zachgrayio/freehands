//! Responses transport. Only one steer may be outstanding per lane: failures before
//! acceptance have no submission ID, so pipelining them would make recovery ambiguous.
use crate::{
    agent::{Control, Event, Limit},
    auth::Settings,
};
use anyhow::{Context, Result, bail, ensure};
use async_openai::types::responses::websocket::{
    ResponseSteerEvent, ResponseSteerInput, ResponseSteerPendingEvent, ResponsesClientEvent,
};
use eventsource_stream::Eventsource;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    net::TcpStream,
    time::{Duration, Instant, timeout, timeout_at},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

// Conservative reuse window, not a claim about provider timeout policy.
const IDLE_LIMIT: Duration = Duration::from_secs(60);

const WRITE: Duration = Duration::from_secs(30);
const FIRST: Duration = Duration::from_secs(120);
const PROGRESS: Duration = Duration::from_secs(180);
const RESPONSE_BYTES: usize = 32 << 20;

async fn decode(bytes: impl AsRef<[u8]> + Send + 'static) -> Result<Value> {
    if bytes.as_ref().len() < 64 << 10 {
        Ok(serde_json::from_slice(bytes.as_ref())?)
    } else {
        Ok(crate::cpu(move || serde_json::from_slice(bytes.as_ref())).await??)
    }
}

fn progress(e: &Value) -> bool {
    matches!(
        e["type"].as_str(),
        Some(
            "response.created"
                | "response.output_item.added"
                | "response.output_item.done"
                | "response.steer.accepted"
                | "response.completed"
                | "response.incomplete"
        )
    ) || (e["type"]
        .as_str()
        .is_some_and(|t| t.starts_with("response.") && t.ends_with(".delta"))
        && e["delta"].as_str().is_some_and(|d| !d.is_empty()))
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
#[derive(Default)]
pub(crate) struct Transport {
    socket: Option<(Socket, Instant)>,
    steer: Option<Steer>,
    pub status: Option<u16>,
    // A successor is not a commit. Keep every in-flight instruction across
    // cancellation, including earlier segments of a multi-steer request.
    unrecorded: Vec<String>,
    completed: std::collections::HashSet<String>,
    pub refresh_reason: Option<&'static str>,
    pub ttft: Option<f32>,
    pub streamed_text: bool,
}
#[derive(Clone)]
struct Steer {
    text: String,
    parent: String,
    accepted: Option<String>,
    required: Vec<String>,
}
pub struct Segment {
    pub response: Value,
    pub before: Option<String>,
}

async fn delta(
    e: &Value,
    c: &Control,
    start: std::time::Instant,
    ttft: &mut Option<f32>,
    streamed: &mut bool,
) {
    let Some(d) = e["delta"].as_str() else { return };
    ttft.get_or_insert_with(|| start.elapsed().as_secs_f32());
    match e["type"].as_str() {
        Some("response.output_text.delta" | "response.refusal.delta") => {
            *streamed = true;
            c.emit(Event::Text(d.into())).await
        }
        Some("response.reasoning_summary_text.delta") => c.emit(Event::Thinking(d.into())).await,
        _ => (),
    }
}
impl Transport {
    pub fn pending(&self) -> bool {
        self.steer.is_some()
    }
    pub fn unrecorded(&self) -> bool {
        !self.unrecorded.is_empty()
    }
    pub fn recorded(&mut self) {
        self.unrecorded.clear();
    }
    pub async fn abort(&mut self, c: &Control) {
        self.socket = None;
        if let Some(s) = self.steer.take() {
            self.unrecorded.push(s.text);
        }
        if self.unrecorded() {
            for text in self.unrecorded.drain(..).rev() {
                c.restore(text);
            }
            c.emit(Event::Line(
                "Steer outcome unknown. Check before resubmitting.".into(),
            ))
            .await
        }
    }
    async fn read_http(
        &mut self,
        r: reqwest::Response,
        c: &Control,
        start: std::time::Instant,
    ) -> Result<Vec<Segment>> {
        ensure!(
            r.version() == reqwest::Version::HTTP_2,
            "ChatGPT requires HTTP/2"
        );
        if !r.status().is_success() {
            let status = r.status();
            self.status = Some(status.as_u16());
            let bytes = timeout(WRITE, crate::auth::read_body(r, 64 << 10)).await??;
            let body = String::from_utf8_lossy(&bytes);
            self.refresh_reason = crate::auth::refresh_reason(status.as_u16(), &body);
            if self.refresh_reason.is_some() {
                bail!("HTTP {status}: ChatGPT authentication failed")
            }
            bail!(
                "HTTP {status}: {}",
                body.chars().take(1200).collect::<String>()
            )
        }
        // Enforce the byte budget upstream of SSE assembly, including
        // comments and events that never send a terminating blank line.
        let mut left = RESPONSE_BYTES;
        let mut stream = r
            .bytes_stream()
            .map(move |chunk| -> Result<_> {
                let bytes = chunk?;
                left = left
                    .checked_sub(bytes.len())
                    .context("Model stream too large")?;
                Ok(bytes)
            })
            .eventsource();
        let mut active = None;
        let mut deadline = Instant::now() + FIRST;
        while let Some(event) = timeout_at(deadline, stream.next())
            .await
            .context("No model progress")?
        {
            ensure!(Instant::now() < deadline, "No model progress");
            let data = event?.data;
            if data == "[DONE]" {
                break;
            }
            let mut e = decode(data).await?;
            correlate(&e, &mut active)?;
            if progress(&e) {
                deadline = Instant::now() + PROGRESS;
            }
            delta(&e, c, start, &mut self.ttft, &mut self.streamed_text).await;
            match e["type"].as_str() {
                Some("response.completed") => {
                    return Ok(vec![Segment {
                        response: e["response"].take(),
                        before: None,
                    }]);
                }
                Some("response.incomplete") => return Err(incomplete(&e)),
                Some("error" | "response.failed") => {
                    bail!("Response failed: {}", failure(&e))
                }
                _ => (),
            }
        }
        bail!("HTTP stream ended without response.completed")
    }
    pub async fn request(
        &mut self,
        settings: &Settings,
        plan: bool,
        token: &str,
        build: impl FnOnce() -> Value + Send + 'static,
        c: &Control,
    ) -> Result<Vec<Segment>> {
        self.status = None;
        ensure!(!self.unrecorded(), "Unrecorded steering input");
        self.refresh_reason = None;
        self.ttft = None;
        self.streamed_text = false;
        let start = std::time::Instant::now();
        let url = settings.endpoint(&settings.base, "responses");
        ensure!(
            !plan || !self.pending(),
            "Cannot switch transports mid-steer"
        );
        let pending = self.steer.clone();
        let (session, body) = crate::cpu(move || -> Result<_> {
            let mut body = build();
            let session = body["prompt_cache_key"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if plan {
                body["stream"] = json!(true);
            } else {
                body["type"] = json!("response.create");
                body["stream_id"] = json!("main");
                if let Some(s) = pending {
                    s.continue_with(&mut body)?;
                }
            }
            Ok((session, serde_json::to_string(&body)?))
        })
        .await??;
        ensure!(!c.cancel.is_cancelled(), "Interrupted");
        if plan {
            self.socket = None;
            let r = timeout(
                FIRST,
                settings
                    .http
                    .post(url)
                    .version(reqwest::Version::HTTP_2)
                    .bearer_auth(token)
                    .header("session_id", session)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body)
                    .send(),
            )
            .await
            .context("Timed out waiting for model headers")??;
            return self.read_http(r, c, start).await;
        }
        // A long command can outlive an idle socket. Replace it *before* sending
        // anything, never replay an ambiguous request. A pending steer, however,
        // is bound to its parent on this exact connection.
        let reusable = self.socket.take().filter(|(_, last)| {
            self.pending() || (last.elapsed() < IDLE_LIMIT && self.completed.len() < 1024)
        });
        let mut ws = match reusable {
            Some((ws, _)) => ws,
            None => {
                ensure!(!self.pending(), "Lost pending steer connection");
                self.completed.clear();
                let mut req = url.replacen("http", "ws", 1).into_client_request()?;
                req.headers_mut()
                    .insert("authorization", format!("Bearer {token}").parse()?);
                req.headers_mut().insert("session_id", session.parse()?);
                let config = WebSocketConfig::default()
                    .max_message_size(Some(16 << 20))
                    .max_frame_size(Some(16 << 20));
                timeout(
                    Duration::from_secs(20),
                    connect_async_with_config(req, Some(config), false),
                )
                .await??
                .0
            }
        };
        ensure!(!c.cancel.is_cancelled(), "Interrupted");
        timeout(WRITE, ws.send(Message::text(body)))
            .await
            .context("Model submission timed out; outcome unknown")??;
        let mut deadline = Instant::now() + FIRST;
        let mut left = RESPONSE_BYTES;
        let mut active: Option<String> = None;
        let mut segments: Vec<Segment> = vec![];
        let mut before = None;
        let mut rejected = false;
        loop {
            ensure!(Instant::now() < deadline, "No model progress");
            let frame = tokio::select! {
                r = timeout_at(deadline, ws.next()) => {
                    r.context("No model progress")?.context("WebSocket closed")??
                }
                text = c.next(), if active.is_some() && self.steer.is_none() && !rejected => {
                    let parent: String = active.clone().unwrap();
                    let event = ResponsesClientEvent::Steer(ResponseSteerEvent {
                        previous_response_id: parent.clone(),
                        input: ResponseSteerInput::Text(text.clone()),
                    });
                    self.steer = Some(Steer { text, parent, accepted: None, required: vec![] });
                    let data = crate::cpu(move || serde_json::to_string(&event)).await??;
                    ensure!(!c.cancel.is_cancelled(), "Interrupted");
                    timeout(WRITE, ws.send(Message::text(data))).await.context("Steer submission timed out; outcome unknown")??;
                    c.emit(Event::Line("Steering…".into())).await;
                    continue;
                }
            };
            left = left
                .checked_sub(frame.len())
                .context("Model stream too large")?;
            let mut e = match frame {
                Message::Text(t) => decode(t).await?,
                Message::Binary(b) => decode(b).await?,
                Message::Close(_) => bail!("WebSocket closed"),
                _ => {
                    timeout(WRITE, ws.flush())
                        .await
                        .context("WebSocket flush timed out")??;
                    continue;
                }
            };
            ensure!(
                e.get("stream_id").is_none_or(|id| id == "main"),
                "Unexpected model stream"
            );
            let id = correlate(&e, &mut active)?;
            ensure!(
                id.is_none_or(|id| !self.completed.contains(id)),
                "Duplicate response ID"
            );
            if progress(&e) {
                deadline = Instant::now() + PROGRESS;
            }
            delta(&e, c, start, &mut self.ttft, &mut self.streamed_text).await;
            match e["type"].as_str() {
                Some("response.created") => {
                    ensure!(e["response"]["id"].is_string(), "Missing response ID");
                    if let Some(s) = &self.steer {
                        ensure!(
                            s.accepted.is_some()
                                && (!segments.is_empty() || !s.required.is_empty()),
                            "Unexpected steer successor"
                        );
                        ensure!(
                            e["response"]
                                .get("previous_response_id")
                                .is_none_or(|id| id.is_null() || id == &s.parent),
                            "Wrong successor parent"
                        );
                        let s = self.steer.take().unwrap();
                        self.unrecorded.push(s.text.clone());
                        c.emit(Event::Line(format!("↳ {}", s.text))).await;
                        before = Some(s.text);
                    }
                }
                Some("response.steer.accepted") => {
                    let s = self.steer.as_mut().context("Unexpected acceptance")?;
                    ensure!(
                        s.accepted.is_none() && e["steer"]["previous_response_id"] == s.parent,
                        "Wrong steer parent"
                    );
                    s.accepted = Some(
                        e["steer"]["id"]
                            .as_str()
                            .filter(|id| !id.is_empty())
                            .context("Missing steer ID")?
                            .to_owned(),
                    );
                }
                Some("response.steer.failed") => {
                    let s = self.steer.as_ref().context("Unexpected steer rejection")?;
                    ensure!(
                        e["steer"]
                            .get("previous_response_id")
                            .is_none_or(|id| id == &s.parent)
                            && s.accepted.as_ref().is_none_or(|id| e["steer"]["id"] == *id),
                        "Wrong steer rejection"
                    );
                    let s = self.steer.take().unwrap();
                    c.restore(s.text);
                    c.emit(Event::Line("Steer rejected; queued for next step".into()))
                        .await;
                    rejected = true;
                    if active.is_none() && !segments.is_empty() {
                        break;
                    }
                }
                Some("response.steer.pending") => {
                    let p: ResponseSteerPendingEvent = serde_json::from_value(e)?;
                    let s = self.steer.as_mut().context("Unexpected pending steer")?;
                    ensure!(
                        s.accepted.as_ref() == Some(&p.steer.id)
                            && s.parent == p.steer.previous_response_id
                            && active.is_none()
                            && !segments.is_empty()
                            && !p.required_input.is_empty(),
                        "Unexpected pending parent"
                    );
                    for stub in p.required_input {
                        use async_openai::types::responses::websocket::ResponseSteerRequiredInput;
                        let ResponseSteerRequiredInput::FunctionCallOutput(call) = stub else {
                            bail!("Unsupported tool result")
                        };
                        let parent = &segments.last().unwrap().response;
                        ensure!(
                            parent["id"] == s.parent
                                && parent["output"].as_array().is_some_and(|items| items
                                    .iter()
                                    .any(|v| v["type"] == "function_call"
                                        && v["call_id"] == call.call_id))
                                && !s.required.contains(&call.call_id),
                            "Unexpected required tool result"
                        );
                        s.required.push(call.call_id)
                    }
                    break;
                }
                Some("response.completed" | "response.incomplete") => {
                    if let Some(s) = &self.steer {
                        ensure!(
                            e["response"]["id"] == s.parent && s.required.is_empty(),
                            "Unexpected steer terminal"
                        );
                    }
                    if e["type"] == "response.incomplete"
                        && !(e["response"]["incomplete_details"]["reason"] == "steered"
                            && self.pending())
                    {
                        return Err(incomplete(&e));
                    }
                    let id = e["response"]["id"]
                        .as_str()
                        .context("Missing response ID")?;
                    self.completed.insert(id.to_owned());
                    segments.push(Segment {
                        response: e["response"].take(),
                        before: before.take(),
                    });
                    active = None;
                    if !self.pending() {
                        break;
                    }
                }
                Some("error" | "response.failed") => {
                    self.status = e["status"].as_u64().map(|s| s as u16);
                    bail!("Response failed: {}", failure(&e))
                }
                _ => (),
            }
        }
        self.socket = Some((ws, Instant::now()));
        Ok(segments)
    }
}
fn correlate<'a>(e: &Value, active: &'a mut Option<String>) -> Result<Option<&'a str>> {
    // Some endpoints omit created. Bind the first supplied ID, reject
    // any subsequent change and never reuse a terminal on this socket.
    let kind = e["type"].as_str().unwrap_or_default();
    let created = kind == "response.created";
    ensure!(!created || active.is_none(), "Overlapping responses");
    for id in [e.get("response_id"), e["response"].get("id")]
        .into_iter()
        .flatten()
    {
        let id = id
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 1024)
            .context("Invalid response ID")?;
        ensure!(
            active.as_deref().is_none_or(|a| a == id),
            "Unexpected response ID"
        );
        active.get_or_insert_with(|| id.to_owned());
    }

    Ok(active.as_deref())
}
fn incomplete(e: &Value) -> anyhow::Error {
    match e["response"]["incomplete_details"]["reason"].as_str() {
        Some("max_output_tokens") => Limit::OutputTokens.into(),
        Some("content_filter") => Limit::Filtered.into(),
        _ => anyhow::anyhow!("Incomplete response: {}", failure(e)),
    }
}
fn failure(e: &Value) -> &str {
    for code in [
        &e["error"]["code"],
        &e["response"]["error"]["code"],
        &e["code"],
    ] {
        if code == "context_length_exceeded" {
            return "context_length_exceeded";
        }
    }
    e["error"]["message"]
        .as_str()
        .or(e["response"]["error"]["message"].as_str())
        .or(e["message"].as_str())
        .or(e["response"]["incomplete_details"]["reason"].as_str())
        .unwrap_or("unknown error")
}
impl Steer {
    fn continue_with(&self, body: &mut Value) -> Result<()> {
        // Even store=false can reference the hot socket's parent. Never resend the steer.
        let items = body["input"].as_array().context("Missing tool results")?;
        let mut results = vec![];
        for id in &self.required {
            results.push(
                items
                    .iter()
                    .rev()
                    .find(|v| v["type"] == "function_call_output" && v["call_id"] == *id)
                    .context("Required tool result unavailable")?
                    .clone(),
            );
        }
        ensure!(!results.is_empty(), "Missing pending stubs");
        body["input"] = Value::Array(results);
        body["previous_response_id"] = json!(self.parent);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Auth;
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
                assert_eq!(body["input"], expected);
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
            let body = json!({"input":input,"prompt_cache_key":"test"});
            let r = timeout(
                Duration::from_secs(5),
                t.request(&settings, false, "fake", move || body, &control),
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
                || json!({"store":false,"prompt_cache_key":"id"}),
                &c,
            )
            .await
            .unwrap();
        assert_eq!(r[0].response["id"], "ok");
        assert!(matches!(rx.try_recv(),Ok(Event::Text(s)) if s=="hello"));
        assert_eq!(c.queued(), ["followup"]);
        server.abort();
    }
}
