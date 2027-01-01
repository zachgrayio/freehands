//! Plan requests use an HTTP/2 stream with a bounded SSE body.
use super::{
    Control, FIRST, PROGRESS, RESPONSE_BYTES, Segment, Submission, SubmissionTimeout, Transport,
    WRITE, correlate, decode, delta, failure, incomplete, progress, submission_budget,
};
use super::{Transient, sse::Events};
use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt;
use std::time::Duration;
use tokio::time::{Instant, timeout, timeout_at};

pub(crate) fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(PROGRESS + Duration::from_secs(5))
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(None)
        .http2_adaptive_window(true)
        .http2_keep_alive_interval(Some(Duration::from_secs(20)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .user_agent("freehands/0.1")
}

impl Transport {
    pub(super) async fn http(
        &mut self,
        client: &reqwest::Client,
        request: Submission<'_>,
        c: &Control,
    ) -> Result<Vec<Segment>> {
        let Submission {
            url,
            token,
            session,
            replayable,
            body,
            start,
            ..
        } = request;
        // The body write and response headers share one budget. Keep it below
        // the client's read timeout so even very large requests get our diagnostic.
        let bytes = body.len();
        let budget = submission_budget(FIRST, bytes).min(PROGRESS);
        let submitted = Instant::now();
        let r = timeout(
            budget,
            client
                .post(url)
                .version(reqwest::Version::HTTP_2)
                .bearer_auth(token)
                .header("session_id", session)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body)
                .send(),
        )
        .await
        .map_err(|_| {
            SubmissionTimeout(format!(
                "Model submission timed out waiting for response headers; outcome unknown; phase=submit transport=http2 request_bytes={bytes} submit_ms={} budget_ms={}",
                submitted.elapsed().as_millis(),
                budget.as_millis(),
            ))
        })?
        .inspect_err(|error| {
            // A response timeout or a failed body write is not a connect error.
            if error.is_connect() {
                self.transient = Some(Transient::Connect);
            } else if replayable && error.is_request() && !error.is_builder() {
                self.transient = Some(Transient::StreamInterrupted);
            }
        })?;
        self.read_http(r, c, start, replayable).await
    }

    async fn read_http(
        &mut self,
        r: reqwest::Response,
        c: &Control,
        start: std::time::Instant,
        replayable: bool,
    ) -> Result<Vec<Segment>> {
        ensure!(
            r.version() == reqwest::Version::HTTP_2,
            "ChatGPT requires HTTP/2"
        );
        if !r.status().is_success() {
            let status = r.status();
            self.status = Some(status.as_u16());
            let after = r.headers().get(reqwest::header::RETRY_AFTER).cloned();
            let bytes = timeout(WRITE, crate::auth::read_body(r, 64 << 10)).await??;
            let body = String::from_utf8_lossy(&bytes);
            self.rejected = true;
            self.transient = Transient::http(status.as_u16(), after.as_ref(), &bytes);
            self.refresh_reason = crate::auth::refresh_reason(status.as_u16(), &body);
            let event = serde_json::from_slice(&bytes).unwrap_or_default();
            return Err(super::ModelFailure::new(self.status, &event, &body).into());
        }
        c.emit(super::Event::FirstResponse(start.elapsed())).await;
        // Enforce the byte budget upstream of SSE assembly, including
        // comments and events that never send a terminating blank line.
        let mut left = RESPONSE_BYTES;
        let mut stream = r.bytes_stream();
        let mut events = Events::default();
        let mut active = None;
        let mut first_event = true;
        let mut deadline = Instant::now() + FIRST;
        let mut count = 0usize;
        let interrupted = replayable.then_some(Transient::StreamInterrupted);
        // A busy stream of comments can also cross the deadline without
        // ever blocking on the next chunk.
        let check_progress = |transport: &mut Self, deadline: Instant| -> Result<()> {
            if Instant::now() >= deadline {
                transport.transient = interrupted;
                bail!("No model progress");
            }
            Ok(())
        };
        while let Some(chunk) = timeout_at(deadline, stream.next())
            .await
            .inspect_err(|_| self.transient = interrupted)
            .context("No model progress")?
        {
            check_progress(self, deadline)?;
            let bytes = chunk.inspect_err(|_| self.transient = interrupted)?;
            left = left
                .checked_sub(bytes.len())
                .context("Model stream too large")?;
            for block in bytes.chunks(64 << 10) {
                let mut rest = block;
                while let Some(data) = events.next(&mut rest)? {
                    check_progress(self, deadline)?;
                    if data == b"[DONE]" {
                        bail!(
                            "HTTP stream ended without response.completed ([DONE]; events received: {count})"
                        );
                    }
                    count += 1;
                    let mut e = decode(data).await?;
                    correlate(&e, &mut active)?;
                    let initial = std::mem::take(&mut first_event);
                    if progress(&e).is_some() {
                        deadline = Instant::now() + PROGRESS;
                    }
                    delta(&mut e, c, start, &mut self.ttft, &mut self.streamed_text).await;
                    match e["type"].as_str() {
                        Some("response.completed") => {
                            return Ok(vec![Segment {
                                response: e["response"].take(),
                                before: None,
                                streamed: self.streamed_text,
                            }]);
                        }
                        Some("response.incomplete") => return Err(incomplete(&e)),
                        Some("error" | "response.failed") => {
                            self.rejection(&e, initial, false);
                            return Err(
                                super::ModelFailure::new(self.status, &e, failure(&e)).into()
                            );
                        }
                        _ => (),
                    }
                }
                // A single HTTP chunk may contain thousands of short lines.
                tokio::task::consume_budget().await;
                check_progress(self, deadline)?;
            }
        }
        self.transient = interrupted;
        let end = if events.unfinished() {
            "EOF during an SSE frame"
        } else {
            "EOF"
        };
        bail!("HTTP stream ended without response.completed ({end}; events received: {count})")
    }
}
