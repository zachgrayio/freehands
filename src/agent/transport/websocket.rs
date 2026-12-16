//! Socket lifecycle and the duplex response loop.
use super::{
    Control, Event, FIRST, PROGRESS, RESPONSE_BYTES, Segment, Submission, Transport, WRITE,
    correlate, decode, delta, failure, incomplete, progress,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpStream,
    time::{Duration, Instant, timeout, timeout_at},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

// Conservative reuse window, not a claim about provider timeout policy.
pub(super) const IDLE_LIMIT: Duration = Duration::from_secs(60);

pub(super) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

impl Transport {
    async fn connect(&mut self, url: &str, session: &str, token: &str) -> Result<Socket> {
        // A long command can outlive an idle socket. Replace it *before* sending
        // anything, never replay an ambiguous request. A pending steer, however,
        // is bound to its parent on this exact connection.
        let reusable = self.socket.take().filter(|(_, last)| {
            self.pending() || (last.elapsed() < IDLE_LIMIT && self.completed.len() < 1024)
        });
        if let Some((ws, _)) = reusable {
            return Ok(ws);
        }
        ensure!(!self.pending(), "Lost pending steer connection");
        self.completed.clear();
        let mut req = url.replacen("http", "ws", 1).into_client_request()?;
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
        req.headers_mut().insert("session_id", session.parse()?);
        let config = WebSocketConfig::default()
            .max_message_size(Some(16 << 20))
            .max_frame_size(Some(16 << 20));
        Ok(timeout(
            Duration::from_secs(20),
            connect_async_with_config(req, Some(config), false),
        )
        .await??
        .0)
    }
    pub(super) async fn websocket(
        &mut self,
        request: Submission<'_>,
        c: &Control,
    ) -> Result<Vec<Segment>> {
        let Submission {
            url,
            token,
            session,
            body,
            start,
        } = request;
        let mut ws = self.connect(&url, &session, token).await?;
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
                text = c.next(), if active.is_some() && !self.pending() && !rejected => {
                    let parent: String = active.clone().unwrap();
                    let data = self.prepare_steer(parent,text).await?;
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
            delta(&mut e, c, start, &mut self.ttft, &mut self.streamed_text).await;
            match e["type"].as_str() {
                Some("response.created") => {
                    before = self.successor(&e, !segments.is_empty(), c).await?;
                }
                Some("response.steer.accepted") => self.accept_steer(&e)?,
                Some("response.steer.failed") => {
                    self.reject_steer(&e, c).await?;
                    rejected = true;
                    if active.is_none() && !segments.is_empty() {
                        break;
                    }
                }
                Some("response.steer.pending") => {
                    self.require_tools(e, active.is_some(), &segments)?;
                    break;
                }
                Some("response.completed" | "response.incomplete") => {
                    self.check_parent(&e)?;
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
