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
    async fn summarize(
        &mut self,
        c: &Control,
        mut source: compaction::Prompt,
        window: u64,
    ) -> Result<String> {
        let limit = if window == 0 {
            256 << 10
        } else {
            window.saturating_sub(1400).saturating_mul(2).min(1 << 20) as usize
        };
        let mut limit = limit.max(1024);
        let mut reductions = 0;
        let mut budget = super::transport::RetryBudget::default();
        let start = Instant::now();
        let mut rejected = None;
        let mut segments = loop {
            source.shrink(limit);
            let prompt = &source.text;
            let cap = compaction::summary_cap(prompt, window)?;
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
            if result.is_err() && budget.wait(&self.transport, c).await? {
                continue;
            }
            // Byte estimates can still miss the provider's tokenizer. Only
            // shrink and resubmit a clean rejection, never partial output.
            if let Err(error) = &result
                && self.transport.rejected
                && compaction::overflow(self.transport.status, &error.to_string())
                && prompt.len() > 2048
                && prompt.len() / 2 < limit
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
    /// Once the prompt cache has expired, the next request pays to write the
    /// whole history again. Shorten old tool outputs first.
    pub(super) async fn trim_expired(&mut self, c: &Control) -> Result<()> {
        let known = self.claude_cache().and_then(|ttl| ttl.seconds()).is_some();
        let expired = self.session.meta.cache_expires;
        let Some(expired_s) = expired.and_then(|at| crate::now().checked_sub(at)) else {
            return Ok(());
        };
        if !self.settings.trim_expired_context || !known {
            return Ok(());
        }
        let keep = self
            .session
            .meta
            .compaction_budgets(self.context_window())
            .1;
        let trim = match self.session.plan_trim(keep).await {
            Ok(Some(trim)) => trim,
            Ok(None) => return Ok(()),
            // Trimming only saves money. Never fail a turn over it.
            Err(e) => {
                c.emit(Event::Line(format!("Context not shortened: {e:#}")))
                    .await;
                return Ok(());
            }
        };
        // An edit saved while the archive was written wins.
        self.edits(c).await?;
        let Some(done) = self.session.commit_trim(trim) else {
            return Ok(());
        };
        c.emit(Event::Line(format!(
            "Prompt cache expired. Shortened {} old tool outputs (~{} tokens). Full text: {}",
            done.outputs,
            done.tokens,
            done.archive.display()
        )))
        .await;
        self.session
            .log_event(LogEvent::ContextTrim {
                archive: done.archive,
                outputs: done.outputs,
                estimated_tokens_removed: done.tokens,
                expired_s,
            })
            .await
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
