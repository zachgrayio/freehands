//! Account for every response segment before deciding what the turn does next.
use super::{Agent, Control, Event, Outcome, transport::Segment};
use crate::{
    session::{Mode, message},
    shell,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Instant;

pub(super) enum Step {
    RetryEmpty,
    Tools(Vec<Value>),
    Finished(Outcome),
}

impl<R: shell::Runner> Agent<R> {
    pub(super) async fn record_reply(
        &mut self,
        segments: Vec<Segment>,
        t: Instant,
        c: &Control,
    ) -> Result<Step> {
        let n = segments.len();
        let mut calls = vec![];
        let mut retry_empty = false;
        let mut outcome = Outcome::Answer;
        for (i, segment) in segments.into_iter().enumerate() {
            let s = &mut self.session;
            if let Some(ref text) = segment.before {
                s.journal("user", text).await?;
                s.log("steered_message", json!({"text":text})).await?;
                if s.meta.mode == Mode::Local {
                    s.push(message("user", text))
                }
            }
            let r = segment.response;
            let output = r["output"].as_array().context("Missing output")?;
            let id = r["id"].as_str().context("Missing response ID")?;
            let mut answered = false;
            for v in output {
                if v["type"] == "function_call" {
                    calls.push(v.clone())
                } else if v["type"] == "message"
                    && v["role"] != "user"
                    && let Some(parts) = v["content"].as_array()
                {
                    for p in parts {
                        if let Some(text) = p["text"]
                            .as_str()
                            .or(p["refusal"].as_str())
                            .filter(|t| !t.trim().is_empty())
                        {
                            answered = true;
                            if p["refusal"].is_string() {
                                outcome = Outcome::Refusal;
                            }
                            if !self.transport.streamed_text {
                                c.emit(Event::UnstreamedText(text.to_owned())).await;
                            }
                            s.journal("assistant", text).await?
                        }
                    }
                }
            }
            s.meta.account(&r["usage"]);
            let compacted =
                s.meta.mode == Mode::Api && output.iter().any(|v| v["type"] == "compaction");
            if compacted {
                c.emit(Event::Line(
                    "Server compacted context. Next response will refresh usage.".into(),
                ))
                .await;
            }
            c.emit(Event::Usage {
                context: s.meta.context,
                cost: (!s.meta.cost_unknown).then_some(s.meta.cost),
            })
            .await;
            // A successful transport is not a successful turn. Keep the same input for
            // an empty final reply, without replaying tools or losing charged usage.
            let last = i + 1 == n && calls.is_empty();
            retry_empty = last && !answered;
            if !retry_empty {
                s.accept(id, output, last);
            } else if s.meta.mode == Mode::Api && (compacted || i > 0 || segment.before.is_some()) {
                // Continue from the committed steer or compaction, never resend its input.
                s.accept(id, output, false);
                s.push(message(
                    "developer",
                    "Continue and provide the final answer.",
                ));
            }
            s.log(
                "api_response",
                json!({
                    "id": id, "model": s.meta.model, "effort": s.meta.effort,
                    "mode": s.meta.mode, "tool_calls": calls.len(),
                    "ttft_s": self.transport.ttft, "duration_s": t.elapsed().as_secs_f32(),
                    "usage": r["usage"], "cost_usd": s.meta.cost, "server_compacted":compacted
                }),
            )
            .await?;
        }
        self.session.save().await?;
        self.transport.recorded();
        if retry_empty {
            Ok(Step::RetryEmpty)
        } else if calls.is_empty() {
            ensure!(!self.transport.pending(), "Pending steer without tools");
            Ok(Step::Finished(outcome))
        } else {
            Ok(Step::Tools(calls))
        }
    }
}
