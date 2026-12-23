//! Account for every response segment before deciding what the turn does next.
use super::{Agent, Control, Event, Outcome, transport::Segment};
use crate::{
    session::{LogEvent, Mode, message},
    shell,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::time::Instant;

// Local calls stay in the append-only transcript until the entire batch runs.
// Stored sessions discard their response, so the batch owns those calls.
pub(super) enum Call {
    Local(usize),
    Stored(Value),
}

pub(super) enum Step {
    RetryEmpty,
    Tools(Vec<Call>),
    Finished(Outcome),
}

fn validate_batch<'a>(
    segments: &[Segment],
    mut history: impl Iterator<Item = &'a Value>,
) -> Result<()> {
    // Validate the whole batch before accepting output or running the first
    // side effect. A duplicate call cannot be paired with two results.
    let mut ids = std::collections::HashSet::new();
    for segment in segments {
        let output = segment.response["output"]
            .as_array()
            .context("Missing output")?;
        for item in output {
            ensure!(item.is_object(), "Invalid response item");
            if item["type"] == "function_call" {
                let id = item["call_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("Missing call_id")?;
                ensure!(ids.insert(id), "Duplicate tool call");
            }
            ensure!(
                item["type"] != "function_call_output",
                "Unexpected tool output"
            );
        }
    }
    if !ids.is_empty() {
        ensure!(
            !history.any(|v| v["type"] == "function_call"
                && v["call_id"].as_str().is_some_and(|id| ids.contains(id))),
            "Reused tool call ID"
        );
    }
    Ok(())
}

impl<R: shell::Runner> Agent<R> {
    pub(super) async fn record_reply(
        &mut self,
        segments: Vec<Segment>,
        t: Instant,
        c: &Control,
    ) -> Result<Step> {
        let history = self.session.items().iter();
        // A result-only successor must also be safe to append on rollback.
        let recovery = if self.transport.results_only {
            self.session.rollback_prefix()
        } else {
            &[]
        };
        validate_batch(&segments, history.chain(recovery))?;
        // Only the first full SELF submission measures this exact input. A
        // steered successor or a results-only request cannot validate a prefix.
        if self.session.meta.mode == Mode::Local
            && (self.session.meta.proactive()
                || self
                    .settings
                    .context_window
                    .or_else(|| self.session.meta.known_window())
                    .is_some())
            && !self.transport.results_only
            && let Some(first) = segments.first()
            && first.before.is_none()
        {
            let tokens = first.response["usage"]["input_tokens"].as_u64();
            self.session
                .checkpoint_usage(self.local_context(), tokens)
                .await?;
        }
        let lifetime = self.claude_cache().and_then(|ttl| ttl.seconds());
        let mut parent = None;
        let n = segments.len();
        let mut calls = vec![];
        let mut retry_empty = false;
        let mut outcome = Outcome::Answer;
        for (i, segment) in segments.into_iter().enumerate() {
            let prior_calls = calls.len();
            let s = &mut self.session;
            if let Some(index) = segment.before {
                let instruction = self.transport.instruction(index);
                let text = s.record_steer(instruction.to_owned()).await?;
                s.log_event(LogEvent::SteeredMessage { text }).await?;
                if s.meta.mode == Mode::Local {
                    s.push(message("user", instruction))
                }
            }
            let mut r = segment.response;
            let mut output = std::mem::take(
                r.get_mut("output")
                    .and_then(Value::as_array_mut)
                    .context("Missing output")?,
            );
            let Some(Value::String(id)) = r.get_mut("id").map(Value::take) else {
                anyhow::bail!("Missing response ID")
            };
            let mut answered = false;
            for (index, v) in output.iter_mut().enumerate() {
                if v["type"] == "function_call" {
                    calls.push(match s.meta.mode {
                        Mode::Local => Call::Local(s.items().len() + index),
                        Mode::Api => Call::Stored(v.take()),
                    })
                } else if v["type"] == "message"
                    && v["role"] != "user"
                    && let Some(parts) = v.get_mut("content").and_then(Value::as_array_mut)
                {
                    for part in parts {
                        let refused = part["refusal"].is_string();
                        let key = if part["text"].is_string() {
                            "text"
                        } else {
                            "refusal"
                        };
                        let Some(Value::String(text)) = part.get_mut(key) else {
                            continue;
                        };
                        if text.trim().is_empty() {
                            continue;
                        }
                        answered = true;
                        if refused {
                            outcome = Outcome::Refusal;
                        }
                        *text = s.record_answer(std::mem::take(text)).await?;
                        if !segment.streamed {
                            // A local transcript and a queued UI event have independent lifetimes.
                            let display = match s.meta.mode {
                                Mode::Local => text.clone(),
                                Mode::Api => std::mem::take(text),
                            };
                            c.emit(Event::UnstreamedText(display)).await;
                        }
                    }
                }
            }
            s.meta.account(&r["usage"]);
            s.meta.cache_expires = lifetime.map(|ttl| crate::now() + ttl);
            let compacted =
                s.meta.mode == Mode::Api && output.iter().any(|v| v["type"] == "compaction");
            if compacted {
                c.emit(Event::Line(
                    "Server compacted context. The meter updates when the server reports usage."
                        .into(),
                ))
                .await;
            }
            let cost = (!s.meta.cost_unknown).then_some(s.meta.cost);
            c.emit(Event::Usage {
                context: s.meta.context,
                cost,
            })
            .await;
            // A successful transport is not a successful turn. Keep the same input for
            // an empty final reply, without replaying tools or losing charged usage.
            let last = i + 1 == n && calls.is_empty();
            retry_empty = last && !answered;
            if !retry_empty {
                let eligible = n == 1
                    && segment.before.is_none()
                    && self
                        .transport
                        .reproducible(&output, self.settings.providers());
                if self.transport.results_only && s.meta.mode == Mode::Local {
                    s.append_successor(output);
                } else {
                    s.accept(&id, output, last);
                }
                if eligible {
                    parent = Some(id.clone());
                }
            } else if s.meta.mode == Mode::Api && (compacted || i > 0 || segment.before.is_some()) {
                // Continue from the committed steer or compaction, never resend its input.
                s.accept(&id, output, false);
                s.push(message(
                    "developer",
                    "Continue and provide the final answer.",
                ));
            }
            s.log_event(LogEvent::ApiResponse {
                id,
                model: s.meta.model.clone(),
                effort: s.meta.effort.clone(),
                mode: s.meta.mode,
                tool_calls: calls.len() - prior_calls,
                incremental: i == 0 && self.transport.incremental,
                // Steered successors share one response.create submission.
                request_bytes: if i == 0 {
                    self.transport.request_bytes
                } else {
                    0
                },
                ttft_s: self.transport.ttft,
                duration_s: t.elapsed().as_secs_f32(),
                usage: r["usage"].take(),
                cost_usd: cost,
                server_compacted: compacted,
            })
            .await?;
        }
        // Bash edits the last complete input, never its own unfinished call.
        // Keep the entire local response in the unsaved tail until its results
        // and meter can be checkpointed with it, including on interruption.
        // The parent covers provider output, never our locally appended meter.
        if let Some(id) = parent {
            self.transport.remember(&mut self.session, id);
        }
        if calls.is_empty() {
            if !retry_empty && self.session.meta.mode == Mode::Local {
                self.append_meter(0);
            }
            self.session.save().await?;
        } else {
            self.session.save_before_tools().await?;
        }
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
