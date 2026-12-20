//! Model request construction and retry policy. Never replay tool execution.
mod body;
use super::{Agent, Control, Event, transport::Segment};
use crate::{
    compaction,
    session::{LogEvent, Mode, message},
    shell,
};
use anyhow::{Result, bail};
pub(super) use body::Request;

const NOTEBOOK: &str = include_str!("ocaml.txt");

impl<R: shell::Runner> Agent<R> {
    fn notebook_instructions(&self) -> &'static str {
        if self.peer.is_some() {
            NOTEBOOK
        } else {
            concat!(include_str!("ocaml.txt"), "\n", include_str!("jobs.txt"))
        }
    }
    // Microsoft Freehand v0.1.5 prompt.md, with the Responses image placeholder.
    pub(super) fn local_instructions(&self) -> String {
        format!(
            include_str!("prompt.txt"),
            tool = match self.settings.tool {
                shell::ToolMode::Bash => "Tool: bash.".into(),
                shell::ToolMode::Ocaml => format!("{}\n## Context", self.notebook_instructions()),
            },
            transcript_path = self.runner.transcript(&self.session.dir).display(),
            image_part = "an input_image part",
        )
    }
    pub(super) fn local_context(&self) -> compaction::LocalContext {
        compaction::LocalContext::new(
            &self.session.meta.model,
            &self.local_instructions(),
            self.runner.instructions(),
            match self.settings.tool {
                shell::ToolMode::Bash => &body::TOOL_SCHEMA,
                shell::ToolMode::Ocaml => &body::OCAML_SCHEMA,
            },
        )
    }
    fn workspace_body(&self, c: &Control, tail: &str) -> Request {
        let mut body = self.body();
        if c.workspace.is_some() || self.peer.as_ref().is_some_and(|p| p.advisory) {
            body.workspace(tail, self.settings.advertise_editing);
        }
        body
    }
    fn body(&self) -> Request {
        let s = &self.session;
        let runner = self.runner.instructions();
        let (instructions, context) = match s.meta.mode {
            Mode::Local => (self.local_instructions(), runner),
            // Stored sessions have no editable file.
            Mode::Api if self.settings.tool == shell::ToolMode::Ocaml => (
                format!(
                    "You are a coding assistant. When done, answer without a tool call.\n\n{}{runner}",
                    self.notebook_instructions()
                ),
                "",
            ),
            Mode::Api => (
                format!(
                    "You are a coding assistant. Use bash to inspect and change the workspace. \
                     The harness adds a usage report after each group of tool results. \
                     When you finish the task, answer the user without a tool call.{runner}"
                ),
                "",
            ),
        };
        Request::turn(
            s,
            instructions,
            context,
            self.context_window(),
            self.settings.tool,
        )
    }
    pub(super) async fn credentials(
        &self,
        mode: Mode,
        rejected: Option<&str>,
        c: &Control,
    ) -> Result<crate::auth::Credentials> {
        tokio::select! {
            biased;
            _ = c.cancel.cancelled() => bail!("Interrupted"),
            result = self.settings.credentials(mode, rejected) => result,
        }
    }

    pub(super) async fn request(
        &mut self,
        c: &Control,
        refreshed: &mut bool,
    ) -> Result<Vec<Segment>> {
        let mode = self.session.meta.mode;
        // Stored history belongs to the server. Never estimate the local delta
        // as if it were the conversation or attempt to summarize it on error.
        if mode == Mode::Local && !self.transport.pending() {
            self.compact_local(c, false).await?;
        }
        let eligible = !self.transport.pending();
        // A cancelled API turn discards its unsent inputs. Consume the reset
        // only when the next full request can carry a developer message.
        if eligible
            && self.settings.tool == shell::ToolMode::Ocaml
            && self.runner.take_notebook_reset()
        {
            if mode == Mode::Api {
                self.notes.push(super::NOTEBOOK_RESET.to_owned());
            }
            self.session
                .push(message("developer", super::NOTEBOOK_RESET));
        }
        let tail = if eligible && let Some(peer) = &mut self.peer {
            peer.prepare(mode).await?
        } else {
            String::new()
        };
        if !eligible {
            // Continue on the authenticated socket. connect() refuses to
            // reconnect or fall back to HTTP for a pending steer.
            let body = self.workspace_body(c, &tail);
            c.emit(Event::Waiting).await;
            let result = self
                .transport
                .request(&self.settings, self.plan_digest.is_some(), "", body, c)
                .await;
            if let Err(error) = &result {
                self.session
                    .log_event(LogEvent::ApiError {
                        status: self.transport.status,
                        error: error.to_string(),
                    })
                    .await?;
                if c.cancel.is_cancelled() {
                    bail!("Interrupted");
                }
            }
            return result;
        }
        let mut backoff = 0;
        let mut recovered = false;
        let mut replayed = false;
        let mut retry: Option<(String, &'static str)> = None;
        loop {
            let rejected = retry.as_ref().map(|(token, _)| token.as_str());
            let credentials = self.credentials(mode, rejected, c).await?;
            let plan = credentials.plan;
            let token = credentials.token;
            let current = plan.then(|| {
                use sha2::{Digest, Sha256};
                <[u8; 32]>::from(Sha256::digest(token.as_bytes()))
            });
            let changed = self.plan_digest.is_some() && self.plan_digest != current && plan;
            self.plan_digest = current;
            if let Some((_, reason)) = retry.take() {
                self.session
                    .log_event(LogEvent::AuthRefresh { reason })
                    .await?;
                c.emit(Event::Retry(
                    "Retrying with refreshed ChatGPT credentials.".into(),
                ))
                .await;
            } else if credentials.rotated || changed {
                self.session
                    .log_event(LogEvent::AuthRefresh {
                        reason: "proactive_refresh",
                    })
                    .await?;
            }
            c.emit(Event::Waiting).await;
            let body = self.workspace_body(c, &tail);
            let result = self
                .transport
                .request(&self.settings, plan, &token, body, c)
                .await;
            if result.is_err() && c.cancel.is_cancelled() {
                bail!("Interrupted");
            }
            match result {
                Ok(r) => {
                    if eligible && let Some(peer) = &mut self.peer {
                        peer.accepted();
                    }
                    return Ok(r);
                }
                Err(e) => {
                    let status = self.transport.status;
                    self.session
                        .log_event(LogEvent::ApiError {
                            status,
                            error: e.to_string(),
                        })
                        .await?;
                    if self.transport.results_only
                        || self.transport.pending()
                        || self.transport.unrecorded()
                    {
                        return Err(e);
                    }
                    if self.transport.cache_miss && !replayed {
                        replayed = true;
                        c.emit(Event::Retry(
                            "WebSocket context unavailable. Sending local history.".into(),
                        ))
                        .await;
                        continue;
                    }
                    if self.transport.rejected
                        && matches!(status, Some(429 | 500..=599))
                        && backoff < 2
                    {
                        let delay = std::time::Duration::from_millis(500 << backoff);
                        backoff += 1;
                        c.emit(Event::Retry("Temporary API rejection; retrying.".into()))
                            .await;
                        tokio::select! {
                            _ = c.cancel.cancelled() => bail!("Interrupted"),
                            _ = tokio::time::sleep(delay) => continue,
                        }
                    }
                    if !self.transport.rejected
                        || status.is_some_and(|code| !(400..500).contains(&code))
                    {
                        return Err(e);
                    }
                    if compaction::overflow(status, &e.to_string()) {
                        if mode == Mode::Local && !recovered && self.compact_local(c, true).await? {
                            recovered = true;
                            continue;
                        }
                        return Err(e);
                    }
                    match (status, self.transport.refresh_reason) {
                        (Some(code @ (400 | 422)), reason)
                            if (!plan
                                || reason.is_none()
                                || (*refreshed && reason == Some("400_bad_request_empty")))
                                && !self.transport.upgrade_failed
                                && self.session.rollback() =>
                        {
                            let note = format!(
                                "[harness] HTTP {code}: transcript edit rejected. Restored the unedited history with recent work."
                            );
                            c.emit(Event::Retry(note.clone())).await;
                            self.session.push(message("developer", note));
                            self.session
                                .log_event(LogEvent::TranscriptRecover {})
                                .await?;
                            self.session.save().await?
                        }
                        (_, Some(reason)) if plan && !*refreshed => {
                            *refreshed = true;
                            retry = Some((token, reason));
                        }
                        _ => return Err(e),
                    }
                }
            }
        }
    }
}
