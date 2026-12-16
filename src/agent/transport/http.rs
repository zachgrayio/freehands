//! Plan requests use an HTTP/2 stream with a bounded SSE body.
use super::{
    Control, FIRST, PROGRESS, RESPONSE_BYTES, Segment, Submission, Transport, WRITE, correlate,
    decode, delta, failure, incomplete, progress,
};
use anyhow::{Context, Result, bail, ensure};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use tokio::time::{Instant, timeout, timeout_at};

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
        } = request;
        let r = timeout(
            FIRST,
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
        .context("Timed out waiting for model headers")??;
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
            delta(&mut e, c, start, &mut self.ttft, &mut self.streamed_text).await;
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
}
