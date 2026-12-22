//! The transport distinguishes pre-generation failures from replayable interruptions.
//! Callers own one budget per logical request, never per tool or turn.
use super::{Control, Event, Transport};
use anyhow::Result;
use reqwest::header::HeaderValue;
use serde_json::Value;
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

const MAX_RETRIES: u8 = 2;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug)]
pub(super) enum Transient {
    Connect,
    StreamInterrupted,
    Rejected {
        status: u16,
        after: Option<Duration>,
    },
}

fn retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        // An overflowing delay exceeds any budget. Never shorten it to a normal retry.
        return Some(Duration::from_secs(value.parse().unwrap_or(u64::MAX)));
    }
    Some(
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    )
}

impl Transient {
    fn rejected(status: u16, event: &Value, after: Option<Duration>) -> Option<Self> {
        if !matches!(status, 429 | 500..=599)
            || [&event["error"], &event["response"]["error"], event]
                .iter()
                .any(|e| {
                    e["type"] == "insufficient_quota"
                        || matches!(
                            e["code"].as_str(),
                            Some("insufficient_quota" | "previous_response_not_found")
                        )
                })
        {
            return None;
        }
        Some(Self::Rejected { status, after })
    }

    pub(super) fn http(status: u16, header: Option<&HeaderValue>, body: &[u8]) -> Option<Self> {
        if !matches!(status, 429 | 500..=599) {
            return None;
        }
        let after = header.and_then(|h| h.to_str().ok()).and_then(retry_after);
        let event = serde_json::from_slice(body).unwrap_or(Value::Null);
        Self::rejected(status, &event, after)
    }

    pub(super) fn event(status: u16, event: &Value) -> Option<Self> {
        let after = event["headers"]
            .as_object()
            .and_then(|headers| {
                headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
            })
            .and_then(|(_, v)| v.as_str())
            .and_then(retry_after);
        Self::rejected(status, event, after)
    }
}

#[derive(Default)]
pub(in crate::agent) struct RetryBudget {
    connects: u8,
    rejections: u8,
    started: Option<Instant>,
}

impl RetryBudget {
    pub(in crate::agent) async fn wait(
        &mut self,
        transport: &Transport,
        c: &Control,
    ) -> Result<bool> {
        if transport.pending()
            || transport.results_only
            || transport.unrecorded()
            || transport.refresh_reason.is_some()
        {
            return Ok(false);
        }
        let (count, reason, after) = match transport.transient {
            Some(Transient::StreamInterrupted) => (
                &mut self.connects,
                "Connection interrupted. Discarding partial response. Reconnecting".to_owned(),
                None,
            ),
            Some(Transient::Connect) => (
                &mut self.connects,
                "Model connection failed. Retrying".to_owned(),
                None,
            ),
            Some(Transient::Rejected { status, after }) if transport.rejected => (
                &mut self.rejections,
                format!("Model request rejected ({status}). Retrying"),
                after,
            ),
            _ => return Ok(false),
        };
        if *count >= MAX_RETRIES {
            return Ok(false);
        }
        let start = *self.started.get_or_insert_with(Instant::now);
        let base = 500u64 << *count;
        let delay =
            Duration::from_millis(fastrand::u64(base / 2..=base)).max(after.unwrap_or_default());
        if start.elapsed().saturating_add(delay) > WINDOW {
            return Ok(false);
        }
        *count += 1;
        c.emit(Event::Retry(format!(
            "{reason} in {:.2}s ({}/{MAX_RETRIES}).",
            delay.as_secs_f64(),
            *count
        )))
        .await;
        tokio::select! {
            biased;
            _ = c.cancel.cancelled() => anyhow::bail!("Interrupted"),
            _ = tokio::time::sleep(delay) => Ok(start.elapsed() <= WINDOW),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_and_permanent_quota() {
        assert_eq!(retry_after(" 7 "), Some(Duration::from_secs(7)));
        assert_eq!(
            retry_after("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(Duration::ZERO)
        );
        assert_eq!(retry_after("invalid"), None);
        let header = HeaderValue::from_static("30");
        assert!(
            matches!(Transient::http(503, Some(&header), b"busy"),Some(Transient::Rejected {after:Some(d),..}) if d==Duration::from_secs(30))
        );
        assert!(
            Transient::http(
                429,
                Some(&header),
                br#"{"error":{"type":"insufficient_quota"}}"#
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn retry_budgets_are_separate_and_wait_is_interruptible() -> Result<()> {
        let mut budget = RetryBudget {
            connects: MAX_RETRIES,
            ..Default::default()
        };
        let mut t = Transport {
            transient: Some(Transient::Connect),
            ..Default::default()
        };
        let (c, mut events) = Control::new();
        assert!(!budget.wait(&t, &c).await?);
        t.rejected = true;
        t.transient = Some(Transient::Rejected {
            status: 429,
            after: Some(Duration::from_secs(30)),
        });
        let cancel = async {
            assert!(matches!(events.recv().await, Some(Event::Retry(_))));
            c.cancel.cancel();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(budget.wait(&t, &c), cancel)
        })
        .await?;
        assert_eq!(result.expect_err("cancelled").to_string(), "Interrupted");
        Ok(())
    }
}
