//! Responses routing, per-connection state and common event semantics.
mod continuation;
mod failure;
mod http;
mod retry;
mod sse;
mod steering;
#[cfg(test)]
mod tests;
mod websocket;

use super::{Control, Event, Limit, request::Request};
use crate::auth::Settings;
use anyhow::{Context, Result, ensure};
pub(crate) use failure::ModelFailure;
pub(super) use retry::RetryBudget;
use retry::Transient;
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;
use steering::Steer;
use tokio::time::Instant;
use websocket::Socket;

/// Sanitized disconnect diagnostics. Never retain the peer's free-form reason.
#[derive(Debug)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct WebSocketClosed(String);

impl std::fmt::Display for WebSocketClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WebSocketClosed {}

/// The server may have processed the request. Never replay it automatically.
#[derive(Debug)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct SubmissionTimeout(String);

impl std::fmt::Display for SubmissionTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SubmissionTimeout {}

pub(crate) use http::client_builder as http_builder;

const WRITE: Duration = Duration::from_secs(30);
const FIRST: Duration = Duration::from_secs(120);
const PROGRESS: Duration = Duration::from_secs(180);
const RESPONSE_BYTES: usize = 32 << 20;

// Allow one additional second per started MiB on slow uplinks.
fn submission_budget(base: Duration, bytes: usize) -> Duration {
    base + Duration::from_secs(u64::try_from(bytes.div_ceil(1 << 20)).unwrap_or(u64::MAX))
}

async fn decode(bytes: impl AsRef<[u8]> + Send + 'static) -> Result<Value> {
    if bytes.as_ref().len() < 64 << 10 {
        Ok(serde_json::from_slice(bytes.as_ref())?)
    } else {
        Ok(crate::runtime::cpu(move || serde_json::from_slice(bytes.as_ref())).await??)
    }
}

// Return only fixed labels. Event names can contain arbitrary server data.
fn progress(e: &Value) -> Option<&'static str> {
    match e["type"].as_str()? {
        "response.created" => Some("created"),
        "response.output_item.added" => Some("item_added"),
        "response.output_item.done" => Some("item_done"),
        "response.steer.accepted" => Some("steer_accepted"),
        "response.completed" | "response.incomplete" => Some("terminal"),
        t if t.starts_with("response.")
            && t.ends_with(".delta")
            && e["delta"].as_str().is_some_and(|d| !d.is_empty()) =>
        {
            Some("delta")
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Transport {
    socket: Option<(Socket, Instant)>,
    route: Option<[u8; 32]>,
    pub http_fallback: bool,
    steer: Option<Steer>,
    pub status: Option<u16>,
    transient: Option<Transient>,
    // A successor is not a commit. Keep every in-flight instruction across
    // cancellation, including earlier segments of a multi-steer request.
    unrecorded: Vec<String>,
    completed: std::collections::HashSet<String>,
    pub refresh_reason: Option<&'static str>,
    pub ttft: Option<f32>,
    pub streamed_text: bool,
    pub request_bytes: usize,
    full_size: Option<(usize, usize)>,
    continuation: continuation::Cache,
    pub incremental: bool,
    pub results_only: bool,
    pub cache_miss: bool,
    // Only a definitive pre-generation rejection can enter generic recovery.
    pub rejected: bool,
    pub upgrade_failed: bool,
}

pub(super) struct Segment {
    pub response: Value,
    pub before: Option<usize>,
    pub streamed: bool,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Wire<'a> {
    Http {
        stream: bool,
        #[serde(flatten)]
        body: &'a Request,
    },
    WebSocket {
        r#type: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        stream_id: Option<&'static str>,
        #[serde(flatten)]
        body: &'a Request,
    },
}

struct Submission<'a> {
    url: String,
    token: &'a str,
    session: String,
    body: String,
    parent: Option<String>,
    replayable: bool,
    start: std::time::Instant,
}

async fn delta(
    e: &mut Value,
    c: &Control,
    start: std::time::Instant,
    ttft: &mut Option<f32>,
    streamed: &mut bool,
) {
    let Some(Value::String(d)) = e.get_mut("delta") else {
        return;
    };
    let d = std::mem::take(d);
    ttft.get_or_insert_with(|| start.elapsed().as_secs_f32());
    match e["type"].as_str() {
        Some("response.output_text.delta" | "response.refusal.delta") => {
            *streamed = true;
            c.emit(Event::Text(d)).await
        }
        Some("response.reasoning_summary_text.delta") => c.emit(Event::Thinking(d)).await,
        _ => (),
    }
}
impl Transport {
    // Some gateways attach an ID but no HTTP status to a failed create.
    // Never retry after generation or when an earlier event could have accepted input.
    fn rejection(&mut self, e: &Value, first: bool, plain: bool) {
        let auth = [&e["error"], &e["response"]["error"], e].iter().any(|err| {
            matches!(
                err["code"].as_str(),
                Some(
                    "invalid_api_key"
                        | "invalid_token"
                        | "invalid_access_token"
                        | "token_expired"
                        | "unauthorized"
                )
            )
        });
        self.status = e["status"].as_u64().and_then(|s| s.try_into().ok());
        // A contradictory cache miss must not bypass strict replay checks.
        let transient = self.status.and_then(|s| Transient::event(s, e));
        self.rejected = first
            && self.ttft.is_none()
            && no_generation(e)
            && (plain
                || input_overflow(e)
                || auth
                || self.status == Some(401)
                || transient.is_some());
        if self.rejected {
            self.transient = transient;
            self.refresh_reason = if auth {
                Some("credential_rejected")
            } else {
                self.status
                    .and_then(|status| crate::auth::refresh_reason(status, failure(e)))
            };
        }
    }

    pub fn pending(&self) -> bool {
        self.steer.is_some()
    }
    pub fn instruction(&self, index: usize) -> &str {
        &self.unrecorded[index]
    }
    pub fn unrecorded(&self) -> bool {
        !self.unrecorded.is_empty()
    }
    pub fn recorded(&mut self) {
        self.unrecorded.clear();
    }
    pub async fn abort(&mut self, c: &Control) {
        self.socket = None;
        self.continuation = Default::default();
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
        mut body: Request,
        c: &Control,
    ) -> Result<Vec<Segment>> {
        self.status = None;
        self.transient = None;
        self.rejected = false;
        self.upgrade_failed = false;
        self.results_only = self.pending();
        self.incremental = false;
        self.cache_miss = false;
        ensure!(!self.unrecorded(), "Unrecorded steering input");
        self.refresh_reason = None;
        self.ttft = None;
        self.streamed_text = false;
        let start = std::time::Instant::now();
        let url = settings.endpoint(&settings.base, "responses");
        let prefer_ws = !plan || settings.chatgpt_uses_websocket();
        if prefer_ws && !self.pending() {
            tokio::select! {
                biased;
                _ = c.cancel.cancelled() => anyhow::bail!("Interrupted"),
                result = self.bind_socket(&url, &body.history.prompt_cache_key, token) => result?,
            }
        }
        let use_socket = prefer_ws && !(plan && self.http_fallback);
        // Check before selecting a socket-local delta. The request loop retains
        // the full local input, including any prepared peer tail, across attempts.
        let replayable = body.history.full_len().is_some();
        if use_socket {
            self.incremental = self.select_input(settings, &mut body);
        } else {
            // Never send a connection-local parent over HTTP.
            self.continuation = Default::default();
        }
        // Decide the wire format before encoding. Only a failed handshake can
        // fall back, never a send or a read, nor a connection-bound request.
        let socket = if use_socket {
            let result = tokio::select! {
                biased;
                _ = c.cancel.cancelled() => anyhow::bail!("Interrupted"),
                result = self.connect(&url, &body.history.prompt_cache_key, token) => result,
            };
            match result {
                Ok(ws) => Some(ws),
                Err(_)
                    if plan
                        && !self.pending()
                        && self.refresh_reason.is_none()
                        && !self.incremental
                        && !matches!(
                            self.transient,
                            Some(Transient::Rejected { after: Some(_), .. })
                        )
                        && matches!(
                            self.status,
                            None | Some(400 | 404 | 405 | 426 | 501 | 502 | 503 | 504)
                        ) =>
                {
                    self.http_fallback = true;
                    self.transient = None;
                    self.rejected = false;
                    self.upgrade_failed = false;
                    self.status = None;
                    c.emit(Event::Line("WebSocket unavailable; using HTTP/2. Messages will queue for the next step.".into())).await;
                    None
                }
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let http = socket.is_none();
        ensure!(
            !http || !self.pending(),
            "Cannot switch transports mid-steer"
        );
        if let Some(s) = &self.steer {
            s.continue_with(&mut body)?;
        }
        // Finish the non-abortable encoder before interrupt() can mutate the
        // transcript. Dropping its join handle would force a full COW copy.
        // Retain only a bounded capacity prediction. Standalone, stored and
        // continuation requests never inherit a full transcript allocation.
        let full = body.history.full_len();
        let capacity = match (full, self.full_size) {
            (Some(now), Some((before, bytes))) if now >= before => (bytes + 8192).min(8 << 20),
            _ => 4096,
        };
        let encoder = crate::runtime::spawn_cpu(move || -> Result<_> {
            let wire = if http {
                Wire::Http {
                    stream: true,
                    body: &body,
                }
            } else {
                Wire::WebSocket {
                    r#type: "response.create",
                    // The ChatGPT gateway accepts only the default lane.
                    stream_id: (!plan).then_some("main"),
                    body: &body,
                }
            };
            let mut out = Vec::with_capacity(capacity);
            serde_json::to_writer(&mut out, &wire)?;
            Ok((body.history.into_route(), String::from_utf8(out)?))
        });
        let job = tokio::select! {
            biased;
            _ = c.cancel.cancelled() => anyhow::bail!("Interrupted"),
            job = encoder => job?,
        };
        let ((session, parent), body) = job.await??;
        self.request_bytes = body.len();
        if let Some(len) = full {
            self.full_size = Some((len, body.len()));
        }
        let request = Submission {
            url,
            token,
            session,
            replayable,
            parent,
            body,
            start,
        };
        let send = async {
            if let Some(ws) = socket {
                self.websocket(ws, request, c).await
            } else {
                self.socket = None;
                self.http(&settings.http, request, c).await
            }
        };
        let segments = tokio::select! {
            biased;
            _ = c.cancel.cancelled() => anyhow::bail!("Interrupted"),
            result = send => result?,
        };
        c.emit(Event::Response {
            elapsed: start.elapsed(),
            ttft: self.ttft,
            bytes: self.request_bytes,
        })
        .await;
        Ok(segments)
    }
}

fn correlate<'a>(e: &Value, active: &'a mut Option<String>) -> Result<Option<&'a str>> {
    // Some endpoints omit created. Bind the first supplied ID, reject
    // any subsequent change and never reuse a terminal on this socket.
    let kind = e["type"].as_str().unwrap_or_default();
    if kind == "response.completed" {
        let r = &e["response"];
        ensure!(
            r["error"].is_null() && r.get("status").is_none_or(|v| v == "completed"),
            "Contradictory response completion"
        );
    }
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
// Providers can assign an ID even to an input rejected before generation.
// Only a structured rejection with no output can override the ID guard.
fn input_overflow(e: &Value) -> bool {
    e["type"] == "response.failed" && e["response"]["error"]["code"] == "context_length_exceeded"
}

fn no_generation(e: &Value) -> bool {
    let response = &e["response"];
    response.get("status").is_none_or(|s| s == "failed")
        && response
            .get("output")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        && response["usage"]
            .get("output_tokens")
            .is_none_or(|n| n == 0)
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
