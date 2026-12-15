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
    time::{Duration, Instant, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

// Conservative reuse window, not a claim about provider timeout policy.
const IDLE_LIMIT: Duration = Duration::from_secs(60);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
#[derive(Default)]
pub(crate) struct Transport {
    socket: Option<(Socket, Instant)>,
    steer: Option<Steer>,
    pub status: Option<u16>,
    pub committed_steer: bool,
    pub refresh_reason: Option<&'static str>,
    pub ttft: Option<f32>,
    pub streamed_text: bool,
}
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

fn delta(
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
            c.emit(Event::Text(d.into()))
        }
        Some("response.reasoning_summary_text.delta") => c.emit(Event::Thinking(d.into())),
        _ => (),
    }
}
impl Transport {
    pub fn pending(&self) -> bool {
        self.steer.is_some()
    }
    pub fn abort(&mut self, c: &Control) {
        self.socket = None;
        if let Some(s) = self.steer.take() {
            c.restore(s.text);
            c.emit(Event::Line(
                "Steer outcome unknown. Check before resubmitting.".into(),
            ))
        }
    }
    pub async fn request(
        &mut self,
        settings: &Settings,
        plan: bool,
        token: &str,
        mut body: Value,
        c: &Control,
    ) -> Result<Vec<Segment>> {
        self.status = None;
        self.committed_steer = false;
        self.refresh_reason = None;
        self.ttft = None;
        self.streamed_text = false;
        let start = std::time::Instant::now();
        let url = settings.endpoint(&settings.base, "responses");
        let session = body["prompt_cache_key"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if plan {
            body["stream"] = json!(true);
            let r = settings
                .http
                .post(url)
                .version(reqwest::Version::HTTP_2)
                .bearer_auth(token)
                .header("session_id", session)
                .json(&body)
                .send()
                .await?;
            ensure!(
                r.version() == reqwest::Version::HTTP_2,
                "ChatGPT requires HTTP/2"
            );
            if !r.status().is_success() {
                let status = r.status();
                self.status = Some(status.as_u16());
                let body = r.text().await?;
                self.refresh_reason = crate::auth::refresh_reason(status.as_u16(), &body);
                if self.refresh_reason.is_some() {
                    bail!("HTTP {status}: ChatGPT authentication failed")
                }
                bail!(
                    "HTTP {status}: {}",
                    body.chars().take(1200).collect::<String>()
                )
            }
            let mut stream = r.bytes_stream().eventsource();
            while let Some(event) = stream.next().await {
                let data = event?.data;
                if data == "[DONE]" {
                    break;
                }
                let mut e: Value = serde_json::from_str(&data)?;
                delta(&e, c, start, &mut self.ttft, &mut self.streamed_text);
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
        // A long command can outlive an idle socket. Replace it *before* sending
        // anything, never replay an ambiguous request. A pending steer, however,
        // is bound to its parent on this exact connection.
        let reusable = self
            .socket
            .take()
            .filter(|(_, last)| self.pending() || last.elapsed() < IDLE_LIMIT);
        let mut ws = match reusable {
            Some((ws, _)) => ws,
            None => {
                let mut req = url.replacen("http", "ws", 1).into_client_request()?;
                req.headers_mut()
                    .insert("authorization", format!("Bearer {token}").parse()?);
                req.headers_mut().insert("session_id", session.parse()?);
                timeout(Duration::from_secs(20), connect_async(req))
                    .await??
                    .0
            }
        };
        body["type"] = json!("response.create");
        body["stream_id"] = json!("main");
        if let Some(s) = &self.steer {
            s.continue_with(&mut body)?;
        }
        ws.send(Message::text(body.to_string())).await?;
        let mut active = None;
        let mut segments = vec![];
        let mut before = None;
        let mut rejected = false;
        loop {
            let frame = tokio::select! {
                r = timeout(Duration::from_secs(180), ws.next()) => {
                    r?.context("WebSocket closed")??
                }
                text = c.next(), if active.is_some() && self.steer.is_none() && !rejected => {
                    let parent: String = active.clone().unwrap();
                    let event = ResponsesClientEvent::Steer(ResponseSteerEvent {
                        previous_response_id: parent.clone(),
                        input: ResponseSteerInput::Text(text.clone()),
                    });
                    self.steer = Some(Steer { text, parent, accepted: None, required: vec![] });
                    ws.send(Message::text(serde_json::to_string(&event)?)).await?;
                    c.emit(Event::Line("Steering…".into()));
                    continue;
                }
            };
            let mut e: Value = match frame {
                Message::Text(t) => serde_json::from_str(&t)?,
                Message::Binary(b) => serde_json::from_slice(&b)?,
                Message::Close(_) => bail!("WebSocket closed"),
                _ => {
                    ws.flush().await?;
                    continue;
                }
            };
            delta(&e, c, start, &mut self.ttft, &mut self.streamed_text);
            match e["type"].as_str() {
                Some("response.created") => {
                    if let Some(s) = self.steer.take() {
                        ensure!(s.accepted.is_some(), "Unacknowledged steer");
                        c.emit(Event::Line(format!("↳ {}", s.text)));
                        self.committed_steer = true;
                        before = Some(s.text);
                    }
                    active = Some(
                        e["response"]["id"]
                            .as_str()
                            .context("Missing response ID")?
                            .to_owned(),
                    );
                }
                Some("response.steer.accepted") => {
                    let s = self.steer.as_mut().context("Unexpected acceptance")?;
                    ensure!(
                        e["steer"]["previous_response_id"] == s.parent,
                        "Wrong steer parent"
                    );
                    s.accepted = Some(
                        e["steer"]["id"]
                            .as_str()
                            .context("Missing steer ID")?
                            .to_owned(),
                    );
                }
                Some("response.steer.failed") => {
                    let s = self.steer.take().context("Unexpected steer rejection")?;
                    c.restore(s.text);
                    c.emit(Event::Line("Steer rejected; queued for next step".into()));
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
                            && !segments.is_empty(),
                        "Unexpected pending parent"
                    );
                    for stub in p.required_input {
                        use async_openai::types::responses::websocket::ResponseSteerRequiredInput;
                        let ResponseSteerRequiredInput::FunctionCallOutput(call) = stub else {
                            bail!("Unsupported tool result")
                        };
                        s.required.push(call.call_id)
                    }
                    break;
                }
                Some("response.completed" | "response.incomplete") => {
                    if e["type"] == "response.incomplete"
                        && !(e["response"]["incomplete_details"]["reason"] == "steered"
                            && self.pending())
                    {
                        return Err(incomplete(&e));
                    }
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
                json!({"store":false,"prompt_cache_key":"id"}),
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
