//! Model request construction and retry policy. Never replay tool execution.
mod body;
use super::{Agent, Control, Event, transport::Segment};
use crate::{
    compaction,
    session::{CacheTtl, LogEvent, Mode, message},
    shell,
};
use anyhow::{Result, bail};
use body::Interface;
pub(super) use body::Request;

impl<R: shell::Runner> Agent<R> {
    fn interface(&self) -> Interface {
        if self.settings.tool.is_auto() {
            if self.settings.headless {
                Interface::AutoHeadless
            } else {
                Interface::AutoInteractive
            }
        } else if !self.settings.headless {
            Interface::Interactive
        } else if self.peer.is_none() && self.settings.tool.command_description().is_some() {
            Interface::Command
        } else {
            Interface::Headless
        }
    }
    pub(super) fn command_only(&self) -> bool {
        self.interface() == Interface::Command
    }
    pub(super) fn solo_exec(&self) -> bool {
        self.settings.headless && self.peer.is_none()
    }
    fn notebook_instructions(&self) -> std::borrow::Cow<'static, str> {
        if self.settings.tool.is_auto() {
            let mut prompt = String::from(include_str!("auto.txt").trim_end());
            if self.peer.is_none() {
                let jobs = self
                    .settings
                    .providers()
                    .iter()
                    .filter(|mode| mode.capabilities().managed_jobs)
                    .map(|mode| mode.name())
                    .collect::<Vec<_>>();
                if !jobs.is_empty() {
                    prompt.push_str(&format!("\nOverlap slow builds or tests with independent work using managed jobs in {}. Use spawn in an eval without edits; collect or cancel in the same notebook and turn. See help for syntax.", jobs.join(", ")));
                }
            }
            prompt.into()
        } else if self.command_only() {
            format!("Tool: {}.", self.settings.tool.name()).into()
        } else {
            self.settings.tool.instructions(self.peer.is_none()).into()
        }
    }
    // Keep the language-specific instructions even in the shorter solo SELF prompt.
    pub(super) fn local_instructions(&self) -> String {
        format!(
            include_str!("prompt.txt"),
            guidance = if self.solo_exec() {
                ""
            } else {
                include_str!("guidance.txt")
            },
            edit_hint = if self.solo_exec() {
                ""
            } else {
                " Prefer appending to rewriting earlier items when possible: changing an earlier item can invalidate later reasoning."
            },
            tool = self.notebook_instructions(),
            transcript_path = self.runner.transcript(&self.session.dir).display(),
            image_instruction = if self.solo_exec() {
                "add it as an input_image part"
            } else {
                "append a new user-role message containing an input_image part and an image label (not instructions)"
            },
        )
    }
    pub(super) fn local_context(&self) -> compaction::LocalContext {
        compaction::LocalContext::new(
            &self.session.meta.model,
            &self.local_instructions(),
            self.runner.instructions(),
            &body::schemas(self.settings.providers(), self.interface()),
        )
    }
    fn workspace_body(&self, c: &Control, tail: &str) -> Request {
        let mut body = self.body();
        if c.workspace.is_some() || self.peer.as_ref().is_some_and(|p| p.advisory) {
            body.workspace(tail, self.settings.advertise_editing);
        }
        body
    }
    /// Prompt cache lifetime, for Claude models behind a custom endpoint only.
    pub(super) fn claude_cache(&self) -> Option<CacheTtl> {
        if self.settings.base == crate::auth::BASE || !self.session.meta.model.contains("claude") {
            return None;
        }
        // A person may pause between messages. A headless run does not.
        let default = if self.settings.headless {
            CacheTtl::FiveMinutes
        } else {
            CacheTtl::OneHour
        };
        Some(self.settings.claude_cache_ttl.unwrap_or(default))
    }
    fn body(&self) -> Request {
        let s = &self.session;
        let runner = self.runner.instructions();
        let (instructions, context) = match s.meta.mode {
            Mode::Local => (self.local_instructions(), runner),
            // Stored sessions have no editable file.
            Mode::Api => (
                format!(
                    "You are a coding assistant. When done, answer without a tool call.\n\n{}{runner}",
                    self.notebook_instructions()
                ),
                "",
            ),
        };
        let mut body = Request::turn(
            s,
            instructions,
            context,
            self.context_window(),
            self.settings.providers(),
            self.interface(),
        );
        if let Some(ttl) = self.claude_cache() {
            body.history.late_developer_as_user();
            body.history.cache_for(ttl);
        }
        body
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
        if eligible {
            for &provider in self.settings.providers() {
                if !provider.is_notebook() {
                    continue;
                }
                let reset = if self.settings.tool.is_auto() {
                    self.runner.take_provider_reset(provider)
                } else {
                    self.runner.take_notebook_reset()
                };
                if reset {
                    if mode == Mode::Api {
                        self.notes.push(super::reset_note(provider));
                    }
                    self.session
                        .push(message("developer", super::reset_note(provider)));
                }
            }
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
        let mut budget = super::transport::RetryBudget::default();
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
                    if budget.wait(&self.transport, c).await? {
                        continue;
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
