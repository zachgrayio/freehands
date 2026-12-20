//! Orchestrate isolated summary requests and commit a successful plan.
use super::{Agent, Control, Event, request::Request};
use crate::{
    compaction,
    session::{LogEvent, Mode},
    shell,
};
use anyhow::{Result, bail, ensure};
use std::time::Instant;

impl<R: shell::Runner> Agent<R> {
    async fn summarize(&mut self, c: &Control, prompt: String, window: u64) -> Result<String> {
        // Bound every item type, including raw tool arguments. Keep the
        // beginning and the task-specific format instructions at the end.
        let mut prompt = prompt;
        let limit = if window == 0 {
            256 << 10
        } else {
            window.saturating_sub(1400).saturating_mul(2).min(1 << 20) as usize
        };
        let mut limit = limit.max(1024);
        let mut reductions = 0;
        let start = Instant::now();
        let mut rejected = None;
        let mut segments = loop {
            if prompt.len() > limit {
                const OMITTED: &str = "\n[Middle omitted to fit summary request]\n";
                let half = (limit - OMITTED.len()) / 2;
                let head = prompt.floor_char_boundary(half);
                let tail = prompt.ceil_char_boundary(prompt.len() - half);
                prompt.replace_range(head..tail, OMITTED);
            }
            let cap = compaction::summary_cap(&prompt, window)?;
            let credentials = self
                .credentials(Mode::Local, rejected.as_deref(), c)
                .await?;
            let meta = &self.session.meta;
            let mut body = Request::summary(
                meta.id.clone(),
                meta.model.clone(),
                meta.effort.clone(),
                prompt.clone(),
            );
            // ChatGPT sign-in rejects max_output_tokens. Still check that the prompt fits.
            if !credentials.plan {
                body.max_output_tokens = Some(cap);
            }
            // Never deliver summary deltas to the UI or let a steer target this request.
            let (quiet, _) = Control::new();
            let result = tokio::select! {
                biased;
                _=c.cancel.cancelled()=>bail!("Interrupted"),
                r=self.transport.request(&self.settings,credentials.plan,&credentials.token,body,&quiet)=>r,
            };
            if result.is_err()
                && credentials.plan
                && rejected.is_none()
                && self.transport.refresh_reason.is_some()
            {
                rejected = Some(credentials.token);
                continue;
            }
            // Byte estimates can still miss the provider's tokenizer. Only
            // shrink and resubmit a clean rejection, never partial output.
            if let Err(error) = &result
                && self.transport.rejected
                && compaction::overflow(self.transport.status, &error.to_string())
                && prompt.len() > 2048
                && reductions < 3
            {
                reductions += 1;
                limit = prompt.len() / 2;
                continue;
            }
            break result?;
        };
        ensure!(segments.len() == 1, "Unexpected summary response count");
        let Some(segment) = segments.pop() else {
            bail!("Unexpected summary response count");
        };
        let mut response = segment.response;
        let m = &mut self.session.meta;
        let context = m.context;
        let cost = m.account(&response["usage"]);
        m.context = context;
        self.session
            .log_event(LogEvent::CompactionUsage {
                request_bytes: self.transport.request_bytes,
                model: self.session.meta.model.clone(),
                usage: response
                    .get_mut("usage")
                    .map(serde_json::Value::take)
                    .unwrap_or_default(),
                cost_usd: cost,
                duration_s: start.elapsed().as_secs_f32(),
            })
            .await?;
        compaction::notes(&response)
    }
    pub(super) async fn compact_local(&mut self, c: &Control, forced: bool) -> Result<bool> {
        let m = &self.session.meta;
        debug_assert!(
            m.mode == Mode::Local && !self.transport.pending(),
            "local compaction requires Mode::Local without a pending steer"
        );
        // A display default is not evidence that the model is about to overflow.
        let window = self
            .settings
            .context_window
            .or_else(|| m.known_window())
            .unwrap_or(0);
        let (limit, keep) = m.compaction_budgets(window);
        if !forced && limit.is_none() {
            return Ok(false);
        }
        let context = self.local_context();
        let size = self.session.context_size(context).await?;
        if !forced && limit.is_none_or(|n| size <= n) {
            return Ok(false);
        }
        let reason = if forced {
            "overflow"
        } else if m.proactive() {
            "threshold"
        } else {
            "fallback"
        };
        let Some(mut plan) = self.session.plan(keep).await? else {
            return Ok(false);
        };
        c.emit(Event::Line(format!(
            "Summarizing older context with the model ({reason}, ~{size} tokens)…"
        )))
        .await;
        self.session
            .log_event(LogEvent::CompactionStart {
                reason,
                tokens_before: size,
            })
            .await?;
        let result = async {
            let mut notes = Vec::with_capacity(plan.prompts.len());
            for prompt in std::mem::take(&mut plan.prompts) {
                notes.push(self.summarize(c, prompt, window).await?);
            }
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            self.session.commit_summary(plan, notes).await
        }
        .await;
        match result {
            Ok(archive) => {
                let after = self.session.context_size(context).await?;
                self.session
                    .log_event(LogEvent::Compaction {
                        archive,
                        reason,
                        tokens_before: size,
                        estimated_tokens_after: after,
                    })
                    .await?;
                c.emit(Event::Line(format!(
                    "Context compacted: ~{size} → ~{after} tokens. Original transcript archived."
                )))
                .await;
                Ok(true)
            }
            Err(e) => {
                self.edits(c).await?;
                self.session
                    .log_event(LogEvent::CompactionFailed {
                        reason,
                        error: e.to_string(),
                    })
                    .await?;
                ensure!(!c.cancel.is_cancelled(), "Interrupted");
                c.emit(Event::Line(format!("Context not compacted: {e}")))
                    .await;
                Ok(false)
            }
        }
    }
}
