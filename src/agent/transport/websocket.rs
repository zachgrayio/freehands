//! Socket lifecycle and the duplex response loop.
use super::{
    Control, Event, FIRST, PROGRESS, RESPONSE_BYTES, Segment, Submission, Transient, Transport,
    WRITE, WebSocketClosed, correlate, decode, delta, failure, incomplete, progress,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{FutureExt, SinkExt, StreamExt};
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

#[derive(Clone, Copy, Default)]
struct StreamProgress {
    events: u64,
    last: Option<(Instant, &'static str)>,
}

pub(super) struct Socket {
    pub(super) stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    opened: Instant,
}

impl Socket {
    // No request is outstanding. A queued close, read error or unsolicited
    // application frame makes this socket unsuitable for the next response.
    // Poll without waiting, and bound work even under a flood of control frames.
    fn idle_ready(&mut self) -> bool {
        for _ in 0..8 {
            match self.stream.next().now_or_never() {
                None => return true,
                Some(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
                _ => return false,
            }
        }
        false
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
        // Check before selecting a connection-local continuation. A pending
        // steer owns its incoming frames and must never take this path.
        if !self.pending() && self.socket.as_mut().is_some_and(|(ws, _)| !ws.idle_ready()) {
            self.socket = None;
        }
        Ok(())
    }
    pub(super) async fn connect(
        &mut self,
        url: &str,
        session: &str,
        token: &str,
    ) -> Result<(Socket, Option<Duration>)> {
        use tokio_tungstenite::tungstenite::{Error, error::ProtocolError};
        // A long command can outlive an idle socket. Replace it *before* sending
        // anything, never replay an ambiguous request. A pending steer, however,
        // is bound to its parent on this exact connection.
        let reusable = self.socket.take().filter(|(_, last)| {
            self.pending() || (last.elapsed() < IDLE_LIMIT && self.completed.len() < 1024)
        });
        if let Some((ws, last)) = reusable {
            return Ok((ws, Some(last.elapsed())));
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
        .await
        .inspect_err(|_| self.transient = Some(Transient::Connect))?
        {
            Ok((stream, _)) => Ok((
                Socket {
                    stream,
                    opened: Instant::now(),
                },
                None,
            )),
            Err(Error::Http(response)) => {
                // Preserve auth rejection for token refresh; a failed upgrade
                // says nothing about transcript validity.
                let status = response.status().as_u16();
                self.upgrade_failed = true;
                self.status = Some(status);
                let body = response.body().as_deref().unwrap_or_default();
                self.refresh_reason =
                    crate::auth::refresh_reason(status, &String::from_utf8_lossy(body));
                self.transient = Transient::http(
                    status,
                    response.headers().get(reqwest::header::RETRY_AFTER),
                    body,
                );
                if self.refresh_reason.is_some() || self.transient.is_some() {
                    self.rejected = true;
                }
                bail!("WebSocket upgrade failed: HTTP {status}")
            }
            // No response.create was sent. Never classify an I/O error in the
            // established socket's send/read loop as a connect failure.
            Err(e @ (Error::Io(_) | Error::Protocol(ProtocolError::HandshakeIncomplete))) => {
                self.transient = Some(Transient::Connect);
                Err(e.into())
            }
            Err(e) => Err(e.into()),
        }
    }
    pub(super) async fn websocket(
        &mut self,
        (mut socket, idle): (Socket, Option<Duration>),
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
        let ws = &mut socket.stream;
        let bytes = body.len();
        let incremental = self.incremental;
        // Never log peer-provided event names, close reasons, IDs or payloads.
        let submitted = Instant::now();
        let mut observed = StreamProgress::default();
        let closed = |observed: StreamProgress, phase: &str, source: &str, code: Option<u16>| {
            let (kind, gap) = observed
                .last
                .map_or(("none", 0), |(at, kind)| (kind, at.elapsed().as_millis()));
            let code = code.map_or_else(String::new, |n| format!(" (code {n})"));
            WebSocketClosed(format!(
                "WebSocket closed{code}; phase={phase} request_bytes={bytes} incremental={incremental} reused={} idle_ms={} socket_age_ms={} source={source} request_ms={} events={} last_progress={kind} progress_gap_ms={gap}",
                idle.is_some(),
                idle.unwrap_or_default().as_millis(),
                socket.opened.elapsed().as_millis(),
                submitted.elapsed().as_millis(),
                observed.events,
            ))
        };
        let socket_error = |observed, phase: &str, error| {
            use tokio_tungstenite::tungstenite::{Error, error::ProtocolError};
            match error {
                Error::ConnectionClosed
                | Error::AlreadyClosed
                | Error::Io(_)
                | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => {
                    anyhow::Error::new(error).context(closed(observed, phase, "transport", None))
                }
                _ => anyhow::Error::new(error),
            }
        };
        timeout(WRITE, ws.send(Message::text(body)))
            .await
            .context("Model submission timed out; outcome unknown")?
            .map_err(|e| socket_error(observed, "submit", e))?;
        let mut deadline = Instant::now() + FIRST;
        let mut left = RESPONSE_BYTES;
        let mut active: Option<String> = None;
        let mut segments: Vec<Segment> = vec![];
        let mut before = None;
        let mut rejected = false;
        let mut first_event = true;
        loop {
            ensure!(Instant::now() < deadline, "No model progress");
            let phase = if first_event { "waiting" } else { "streaming" };
            let frame = tokio::select! {
                r = timeout_at(deadline, ws.next()) => {
                    r.context("No model progress")?
                        .with_context(|| closed(observed, phase, "eof", None))?
                        .map_err(|e| socket_error(observed, phase, e))?
                }
                text = c.next(), if active.is_some() && !self.pending() && !rejected => {
                    let parent: String = active.clone().context("Missing active response ID")?;
                    let data = self.prepare_steer(parent,text).await?;
                    ensure!(!c.cancel.is_cancelled(), "Interrupted");
                    timeout(WRITE, ws.send(Message::text(data))).await.context("Steer submission timed out; outcome unknown")?.map_err(|e| socket_error(observed, "steer", e))?;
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
                    return Err(closed(
                        observed,
                        phase,
                        "close_frame",
                        frame.map(|f| f.code.into()),
                    )
                    .into());
                }
                _ => {
                    timeout(WRITE, ws.flush())
                        .await
                        .context("WebSocket flush timed out")?
                        .map_err(|e| socket_error(observed, "flush", e))?;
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
            observed.events += 1;
            if initial {
                c.emit(Event::FirstResponse(start.elapsed())).await;
            }
            if let Some(kind) = progress(&e) {
                let now = Instant::now();
                observed.last = Some((now, kind));
                deadline = now + PROGRESS;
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
        self.socket = Some((socket, Instant::now()));
        Ok(segments)
    }
}
