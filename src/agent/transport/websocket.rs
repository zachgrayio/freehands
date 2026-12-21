//! Socket lifecycle and the duplex response loop.
use super::{
    Control, Event, FIRST, PROGRESS, RESPONSE_BYTES, Segment, Submission, Transport, WRITE,
    WebSocketClosed, correlate, decode, delta, failure, incomplete, progress,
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

fn socket_error(error: tokio_tungstenite::tungstenite::Error) -> anyhow::Error {
    use tokio_tungstenite::tungstenite::{Error, error::ProtocolError};
    match error {
        Error::ConnectionClosed
        | Error::AlreadyClosed
        | Error::Io(_)
        | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => {
            anyhow::Error::new(error).context(WebSocketClosed(None))
        }
        _ => error.into(),
    }
}

impl Transport {
    // A pooled WebSocket authenticates once, unlike an HTTP connection.
    // Never send the next session or bearer on the previous route's socket.
    pub(super) fn bind_socket(&mut self, url: &str, session: &str, token: &str) -> Result<()> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for field in [url, session, token] {
            hash.update(field.len().to_le_bytes());
            hash.update(field.as_bytes());
        }
        let route = hash.finalize().into();
        if self.route != Some(route) {
            ensure!(!self.pending(), "Cannot switch WebSocket route mid-steer");
            self.socket = None;
            self.route = Some(route);
            self.http_fallback = false;
        }
        Ok(())
    }
    pub(super) async fn connect(
        &mut self,
        url: &str,
        session: &str,
        token: &str,
    ) -> Result<Socket> {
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
        // The idle deadline can pass after selecting the delta. Nothing was sent.
        if self.incremental {
            self.cache_miss = true;
            bail!("Continuation socket expired before submission");
        }
        self.completed.clear();
        let mut req = url.replacen("http", "ws", 1).into_client_request()?;
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
        req.headers_mut().insert("session_id", session.parse()?);
        let config = WebSocketConfig::default()
            .max_message_size(Some(16 << 20))
            .max_frame_size(Some(16 << 20));
        match timeout(
            Duration::from_secs(20),
            connect_async_with_config(req, Some(config), true),
        )
        .await?
        {
            Ok((ws, _)) => Ok(ws),
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                // Preserve auth rejection for token refresh; a failed upgrade
                // says nothing about transcript validity.
                let status = response.status().as_u16();
                self.upgrade_failed = true;
                self.status = Some(status);
                let body = response.body().as_deref().unwrap_or_default();
                self.refresh_reason =
                    crate::auth::refresh_reason(status, &String::from_utf8_lossy(body));
                if self.refresh_reason.is_some() || matches!(status, 429 | 500..=599) {
                    self.rejected = true;
                }
                bail!("WebSocket upgrade failed: HTTP {status}")
            }
            Err(e) => Err(e.into()),
        }
    }
    pub(super) async fn websocket(
        &mut self,
        mut ws: Socket,
        request: Submission<'_>,
        c: &Control,
    ) -> Result<Vec<Segment>> {
        let Submission {
            parent,
            body,
            start,
            ..
        } = request;
        ensure!(!c.cancel.is_cancelled(), "Interrupted");
        timeout(WRITE, ws.send(Message::text(body)))
            .await
            .context("Model submission timed out; outcome unknown")?
            .map_err(socket_error)?;
        let mut deadline = Instant::now() + FIRST;
        let mut left = RESPONSE_BYTES;
        let mut active: Option<String> = None;
        let mut segments: Vec<Segment> = vec![];
        let mut before = None;
        let mut rejected = false;
        let mut first_event = true;
        loop {
            ensure!(Instant::now() < deadline, "No model progress");
            let frame = tokio::select! {
                r = timeout_at(deadline, ws.next()) => {
                    r.context("No model progress")?.context(WebSocketClosed(None))?.map_err(socket_error)?
                }
                text = c.next(), if active.is_some() && !self.pending() && !rejected => {
                    let parent: String = active.clone().context("Missing active response ID")?;
                    let data = self.prepare_steer(parent,text).await?;
                    ensure!(!c.cancel.is_cancelled(), "Interrupted");
                    timeout(WRITE, ws.send(Message::text(data))).await.context("Steer submission timed out; outcome unknown")?.map_err(socket_error)?;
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
                Message::Close(frame) => {
                    return Err(WebSocketClosed(frame.map(|f| f.code.into())).into());
                }
                _ => {
                    timeout(WRITE, ws.flush())
                        .await
                        .context("WebSocket flush timed out")?
                        .map_err(socket_error)?;
                    continue;
                }
            };
            ensure!(
                e.get("stream_id").is_none_or(|id| id == "main"),
                "Unexpected model stream"
            );
            // A cache miss is safe to replay only as the first event in
            // direct response to our incremental create. Never infer it from text.
            if first_event
                && self.incremental
                && e["type"] == "error"
                && e["error"]["code"] == "previous_response_not_found"
                && e["status"] == 400
                && e.get("response_id").is_none()
                && e.get("response").is_none()
                && e["error"]
                    .get("param")
                    .is_none_or(|p| p == "previous_response_id")
            {
                self.cache_miss = true;
                self.status = Some(400);
                bail!("WebSocket previous_response_not_found");
            }
            let initial = std::mem::take(&mut first_event);
            if self.incremental
                && segments.is_empty()
                && let Some(echo) = e["response"].get("previous_response_id")
            {
                ensure!(
                    echo.as_str() == parent.as_deref(),
                    "Wrong continuation parent"
                );
            }
            let id = correlate(&e, &mut active)?;
            ensure!(
                id.is_none_or(|id| !self.completed.contains(id)),
                "Duplicate response ID"
            );
            if initial {
                c.emit(Event::FirstResponse(start.elapsed())).await;
            }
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
                        streamed: std::mem::take(&mut self.streamed_text),
                    });
                    active = None;
                    if !self.pending() {
                        break;
                    }
                }
                Some("error" | "response.failed") => {
                    self.rejection(&e, initial, !self.incremental && id.is_none());
                    bail!("Response failed: {}", failure(&e))
                }
                _ => (),
            }
        }
        self.socket = Some((ws, Instant::now()));
        Ok(segments)
    }
}
