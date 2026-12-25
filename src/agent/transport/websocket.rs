//! Socket lifecycle and the duplex response loop.
use super::{
    Control, Event, FIRST, PROGRESS, RESPONSE_BYTES, Segment, Submission, SubmissionTimeout,
    Transient, Transport, WRITE, WebSocketClosed, correlate, decode, delta, failure, incomplete,
    progress,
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

// Keep the route warm during local work. After a longer gap, require proof
// of life before committing to a connection-local continuation.
pub(super) const PROBE_AFTER: Duration = Duration::from_secs(25);
const PONG_TIMEOUT: Duration = Duration::from_secs(3);

/// Budget for writing one frame: WRITE, plus an allowance for body size.
/// A 19 MB request gets 30 s + 1 s/MB = 49 s instead of a flat 30 s.
pub(super) fn write_budget(bytes: usize) -> Duration {
    let mb = u64::try_from(bytes.div_ceil(1 << 20)).unwrap_or(u64::MAX);
    WRITE + Duration::from_secs(mb)
}

/// The budget a unit test can shrink so the timeout path is exercised
/// without waiting the real WRITE window. Zero outside tests.
#[cfg(test)]
pub(super) static TEST_SUBMIT_BUDGET_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Budget for writing one frame, capped by the test hook when set.
pub(super) fn submission_budget(bytes: usize) -> Duration {
    #[cfg(test)]
    {
        let cap = TEST_SUBMIT_BUDGET_MS.load(std::sync::atomic::Ordering::Relaxed);
        if cap != 0 {
            return Duration::from_millis(cap);
        }
    }
    write_budget(bytes)
}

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
    // Only control frames are legal here. A probe never creates a model
    // response. Ignore stale pongs, including one from an interrupted probe.
    async fn probe(&mut self) -> bool {
        let nonce = uuid::Uuid::new_v4().into_bytes();
        let probe = async {
            self.stream
                .send(Message::Ping(nonce.to_vec().into()))
                .await
                .ok()?;
            for _ in 0..8 {
                match self.stream.next().await?.ok()? {
                    Message::Pong(data) if data.as_ref() == nonce => return Some(()),
                    Message::Pong(_) => (),
                    Message::Ping(_) => self.stream.flush().await.ok()?,
                    _ => return None,
                }
            }
            None
        };
        matches!(timeout(PONG_TIMEOUT, probe).await, Ok(Some(()))) && self.idle_ready()
    }

    // Poll only alongside tool execution, never an active response or steer.
    // Returning means the socket is unusable, not that the tool failed.
    async fn maintain(&mut self, mut last: Instant) {
        loop {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(last + PROBE_AFTER) => {
                    if !self.probe().await {
                        return;
                    }
                    last = Instant::now();
                }
                frame = self.stream.next() => match frame {
                    // tungstenite flushes an automatic pong on the next read.
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) if self.idle_ready() => (),
                    _ => return,
                }
            }
        }
    }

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
    pub(in crate::agent) async fn during_tools<F: Future>(&mut self, work: F) -> F::Output {
        tokio::pin!(work);
        if !self.pending()
            && let Some((socket, last)) = &mut self.socket
        {
            tokio::select! {
                biased;
                result = &mut work => return result,
                _ = socket.maintain(*last) => self.socket = None,
            }
        }
        work.await
    }

    // A pooled WebSocket authenticates once, unlike an HTTP connection.
    // Never send the next session or bearer on the previous route's socket.
    pub(super) async fn bind_socket(
        &mut self,
        url: &str,
        session: &str,
        token: &str,
    ) -> Result<()> {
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
        if !self.pending()
            && let Some((mut ws, last)) = self.socket.take()
            && self.completed.len() < 1024
            && ws.idle_ready()
            && (last.elapsed() < PROBE_AFTER || ws.probe().await)
        {
            self.socket = Some((ws, last));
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
        // bind_socket validated the route before input selection. A pending
        // steer bypasses validation and must use its original connection.
        if let Some((ws, last)) = self.socket.take() {
            return Ok((ws, Some(last.elapsed())));
        }
        ensure!(!self.pending(), "Lost pending steer connection");
        // Never send a connection-local parent on a different socket.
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
            replayable,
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
        // A large frame sent over a slow uplink can legitimately take longer
        // than WRITE to drain. Scale the budget with the body, then report a
        // typed timeout instead of the generic credentials fallback.
        let budget = submission_budget(bytes);
        timeout(budget, ws.send(Message::text(body)))
            .await
            .map_err(|_| {
                anyhow::Error::new(SubmissionTimeout::new(format!(
                    "Model submission timed out; outcome unknown; phase=submit request_bytes={bytes} incremental={incremental} reused={} idle_ms={} socket_age_ms={} submit_ms={} budget_ms={}",
                    idle.is_some(),
                    idle.unwrap_or_default().as_millis(),
                    socket.opened.elapsed().as_millis(),
                    submitted.elapsed().as_millis(),
                    budget.as_millis(),
                )))
            })?
            .map_err(|e| socket_error(observed, "submit", e))?;
        let mut deadline = Instant::now() + FIRST;
        let mut left = RESPONSE_BYTES;
        let mut active: Option<String> = None;
        let mut segments: Vec<Segment> = vec![];
        let mut before = None;
        let mut rejected = false;
        let mut first_event = true;
        let steering = c.steering_window();
        loop {
            ensure!(Instant::now() < deadline, "No model progress");
            let phase = if first_event { "waiting" } else { "streaming" };
            let can_steer = active.is_some() && !self.pending() && !rejected;
            steering.set(can_steer);
            let frame = tokio::select! {
                r = timeout_at(deadline, ws.next()) => {
                    r.context("No model progress")?
                        .with_context(|| closed(observed, phase, "eof", None))?
                        .map_err(|e| socket_error(observed, phase, e))?
                }
                text = c.next(), if can_steer => {
                    steering.set(false);
                    let parent: String = active.clone().context("Missing active response ID")?;
                    let data = self.prepare_steer(parent,text).await?;
                    ensure!(!c.cancel.is_cancelled(), "Interrupted");
                    let steer_bytes = data.len();
                    let steer_budget = submission_budget(steer_bytes);
                    timeout(steer_budget, ws.send(Message::text(data)))
                        .await
                        .map_err(|_| {
                            anyhow::Error::new(SubmissionTimeout::new(format!(
                                "Steer submission timed out; outcome unknown; phase=steer request_bytes={steer_bytes} incremental={incremental} reused={} idle_ms={} socket_age_ms={} submit_ms={} budget_ms={}",
                                idle.is_some(),
                                idle.unwrap_or_default().as_millis(),
                                socket.opened.elapsed().as_millis(),
                                submitted.elapsed().as_millis(),
                                steer_budget.as_millis(),
                            )))
                        })?
                        .map_err(|e| socket_error(observed, "steer", e))?;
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
                    let code = frame.map(|f| u16::from(f.code));
                    // Only explicit service restart / try-again-later frames qualify.
                    // No segment has reached tool dispatch. Never regenerate across
                    // a steer, even one rejected earlier in this stream.
                    if replayable
                        && matches!(code, Some(1012 | 1013))
                        && observed.last.is_some()
                        && segments.is_empty()
                        && !rejected
                        && !self.pending()
                        && !self.unrecorded()
                    {
                        self.transient = Some(Transient::StreamInterrupted);
                    }
                    return Err(closed(observed, phase, "close_frame", code).into());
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
