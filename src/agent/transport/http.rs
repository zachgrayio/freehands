//! Plan requests use an HTTP/2 stream with a bounded SSE body.
use super::{
    Control, FIRST, PROGRESS, RESPONSE_BYTES, Segment, Submission, SubmissionTimeout, Transport,
    WRITE, correlate, decode, delta, failure, incomplete, progress,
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

/// Submission budget for HTTP/2: FIRST, plus an allowance for body size.
/// A 19 MB request gets 120 s + 1 s/MB = 139 s.
pub(super) fn submit_budget(bytes: usize) -> Duration {
    let mb = u64::try_from(bytes.div_ceil(1 << 20)).unwrap_or(u64::MAX);
    FIRST + Duration::from_secs(mb)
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
            body,
            start,
            ..
        } = request;
        // HTTP/2 fallback: the submission covers writing the body and waiting
        // for response headers. A large body on a slow uplink can exceed FIRST,
        // so scale the budget with the body and report a typed timeout rather
        // than the generic credentials fallback.
        let bytes = body.len();
        let budget = submit_budget(bytes);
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
            anyhow::Error::new(SubmissionTimeout::new(format!(
                "Model submission timed out waiting for response headers; outcome unknown; phase=submit transport=http2 request_bytes={bytes} submit_ms={} budget_ms={}",
                start.elapsed().as_millis(),
                budget.as_millis(),
            )))
        })?
        .inspect_err(|error| {
            // A response timeout or a failed body write is not a connect error.
            if error.is_connect() {
                self.transient = Some(Transient::Connect);
            }
        })?;
        self.read_http(r, c, start).await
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
            let after = r.headers().get(reqwest::header::RETRY_AFTER).cloned();
            let bytes = timeout(WRITE, crate::auth::read_body(r, 64 << 10)).await??;
            let body = String::from_utf8_lossy(&bytes);
            self.rejected = true;
            self.transient = Transient::http(status.as_u16(), after.as_ref(), &bytes);
            self.refresh_reason = crate::auth::refresh_reason(status.as_u16(), &body);
            if self.refresh_reason.is_some() {
                bail!(
                    "HTTP {status}: ChatGPT authentication failed: {}",
                    body.chars().take(1200).collect::<String>()
                )
            }
            bail!(
                "HTTP {status}: {}",
                body.chars().take(1200).collect::<String>()
            )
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
        while let Some(chunk) = timeout_at(deadline, stream.next())
            .await
            .context("No model progress")?
        {
            ensure!(Instant::now() < deadline, "No model progress");
            let bytes = chunk?;
            left = left
                .checked_sub(bytes.len())
                .context("Model stream too large")?;
            for block in bytes.chunks(64 << 10) {
                let mut rest = block;
                while let Some(data) = events.next(&mut rest)? {
                    ensure!(Instant::now() < deadline, "No model progress");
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
                            bail!("Response failed: {}", failure(&e))
                        }
                        _ => (),
                    }
                }
                // A single HTTP chunk may contain thousands of short lines.
                tokio::task::consume_budget().await;
                ensure!(Instant::now() < deadline, "No model progress");
            }
        }
        let end = if events.unfinished() {
            "EOF during an SSE frame"
        } else {
            "EOF"
        };
        bail!("HTTP stream ended without response.completed ({end}; events received: {count})")
    }
}
