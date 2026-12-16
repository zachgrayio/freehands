//! Model request construction and retry policy. Never replay tool execution.
use super::{Agent, Control, Event, transport::Segment};
use crate::{
    compaction,
    session::{Mode, message},
    shell,
};
use anyhow::{Result, bail};
use serde_json::{Value, json};

impl<R: shell::Runner> Agent<R> {
    fn body(&self) -> impl FnOnce() -> Value + Send + 'static + use<R> {
        let s = &self.session;
        let input = s.input_builder();
        let mut body = json!({});
        let m = &s.meta;
        // Stored chaining preserves history; it does not opt in to compaction.
        if m.mode == Mode::Api
            && let (Some(limit), _) = m.compaction.budgets(&m.model, self.settings.context_window)
        {
            body["context_management"] = json!([{"type":"compaction","compact_threshold":limit}]);
        }
        let mut instructions = String::from(
            "You are a coding assistant. Use bash to inspect and change the workspace. \
             The harness adds a usage report after each group of tool results. \
             When you finish the task, answer the user without a tool call.",
        );
        if m.mode == Mode::Local {
            instructions.push_str(&format!(
                " The file {} contains your context. Edit its items array to manage context. \
             The harness reads your edits after tool execution. Keep active tool calls. Remove completed calls only together with their matching outputs. \
             To view an image, add an input_image part to a user message.",
                self.runner.transcript(&s.dir).display()
            ));
        }
        instructions.push_str(self.runner.instructions());
        body["instructions"] = json!(instructions);
        body["model"] = json!(m.model);
        body["reasoning"] = json!({"effort":m.effort,"summary":"auto"});
        body["parallel_tool_calls"] = json!(true);
        body["tools"] = json!([{
            "type": "function",
            "name": "bash",
            "description": "Run one bash command in the workspace. The tool returns combined stdout and stderr with the exit code. The tool stops the process group after timeout_s seconds.",
            "strict": false,
            "parameters": {
                "type": "object",
                "additionalProperties": false,
                "required": ["command", "description"],
                "properties": {
                    "command": {"type": "string"},
                    "description": {"type": "string", "description": "Describe this command in 5-10 words"},
                    "timeout_s": {"description": "The default timeout is 120 seconds.", "type": "integer", "minimum": 1, "maximum": 86400}
                }
            }
        }]);
        move || {
            let mut request = input();
            request
                .as_object_mut()
                .unwrap()
                .append(body.as_object_mut().unwrap());
            request
        }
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
        self.compact(c, false).await?;
        let mut recovered = false;
        let mode = self.session.meta.mode;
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
                    .log("auth_refresh", json!({"reason":reason}))
                    .await?;
                c.emit(Event::Retry(
                    "Retrying with refreshed ChatGPT credentials.".into(),
                ))
                .await;
            } else if credentials.rotated || changed {
                self.session
                    .log("auth_refresh", json!({"reason":"proactive_refresh"}))
                    .await?;
            }
            c.emit(Event::Waiting).await;
            let body = self.body();
            let result = tokio::select! {
                biased;
                _ = c.cancel.cancelled() => bail!("Interrupted"),
                r = self.transport.request(&self.settings, plan, &token, body, c) => r,
            };
            match result {
                Ok(r) => return Ok(r),
                Err(e) => {
                    let status = self.transport.status;
                    self.session
                        .log("api_error", json!({"status":status,"error":e.to_string()}))
                        .await?;
                    if self.transport.pending() || self.transport.unrecorded() {
                        return Err(e);
                    }
                    if compaction::overflow(status, &e.to_string()) {
                        if !recovered && self.compact(c, true).await? {
                            recovered = true;
                            continue;
                        }
                        return Err(e);
                    }
                    match (status, self.transport.refresh_reason) {
                        (Some(400 | 422), _) if self.session.rollback() => {
                            let note = "Rejected transcript edit. Restored prior context.";
                            c.emit(Event::Retry(note.into())).await;
                            self.session.push(message("developer", note));
                            self.session.log("transcript_recover", json!({})).await?;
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
