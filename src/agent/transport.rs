//! Responses routing, per-connection state and common event semantics.
mod http;
mod steering;
#[cfg(test)]
mod tests;
mod websocket;

use super::{Control, Event, Limit};
use crate::auth::Settings;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use steering::Steer;
use tokio::time::Instant;
use websocket::Socket;

const WRITE: Duration = Duration::from_secs(30);
const FIRST: Duration = Duration::from_secs(120);
const PROGRESS: Duration = Duration::from_secs(180);
const RESPONSE_BYTES: usize = 32 << 20;

async fn decode(bytes: impl AsRef<[u8]> + Send + 'static) -> Result<Value> {
    if bytes.as_ref().len() < 64 << 10 {
        Ok(serde_json::from_slice(bytes.as_ref())?)
    } else {
        Ok(crate::runtime::cpu(move || serde_json::from_slice(bytes.as_ref())).await??)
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

#[derive(Default)]
pub(super) struct Transport {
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

pub(super) struct Segment {
    pub response: Value,
    pub before: Option<String>,
}

struct Submission<'a> {
    url: String,
    token: &'a str,
    session: String,
    body: String,
    start: std::time::Instant,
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
        let (session, body) = crate::runtime::cpu(move || -> Result<_> {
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
        let request = Submission {
            url,
            token,
            session,
            body,
            start,
        };
        if plan {
            self.socket = None;
            self.http(&settings.http, request, c).await
        } else {
            self.websocket(request, c).await
        }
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
