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
    async fn summarize(&mut self, c: &Control, prompt: String) -> Result<String> {
        let credentials = self.credentials(Mode::Local, None, c).await?;
        let meta = &self.session.meta;
        let body = Request::summary(
            meta.id.clone(),
            meta.model.clone(),
            meta.effort.clone(),
            prompt,
        );
        // Never deliver summary deltas to the UI or let a steer target this request.
        let (quiet, _) = Control::new();
        let start = Instant::now();
        let mut segments = tokio::select! {
            biased;
            _=c.cancel.cancelled()=>bail!("Interrupted"),
            r=self.transport.request(&self.settings,credentials.plan,&credentials.token,body,&quiet)=>r?,
        };
        ensure!(segments.len() == 1, "Unexpected summary response count");
        let mut response = segments.pop().unwrap().response;
        let m = &mut self.session.meta;
        let before = m.cost;
        let context = m.context;
        m.account(&response["usage"]);
        m.context = context;
        let cost = m.cost - before;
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
    pub(super) async fn compact(&mut self, c: &Control, forced: bool) -> Result<bool> {
        let m = &self.session.meta;
        if m.mode != Mode::Local || self.transport.pending() {
            return Ok(false);
        }
        let window = self.settings.context_window;
        let (limit, keep) = m.compaction.budgets(&m.model, window);
        if !forced && limit.is_none() {
            return Ok(false);
        }
        let size = self.session.context_size().await?;
        if !forced && limit.is_none_or(|n| size <= n) {
            return Ok(false);
        }
        let reason = if forced {
            "overflow"
        } else if m.compaction.enabled {
            "threshold"
        } else {
            "fallback"
        };
        let Some(mut plan) = self.session.plan(keep, window).await? else {
            return Ok(false);
        };
        c.emit(Event::Line(format!("Compacting older context ({reason})…")))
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
                notes.push(self.summarize(c, prompt).await?);
            }
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            self.session.commit_summary(plan, notes).await
        }
        .await;
        match result {
            Ok(archive) => {
                let after = self.session.meta.context;
                self.session
                    .log_event(LogEvent::Compaction {
                        archive,
                        reason,
                        tokens_before: size,
                        estimated_tokens_after: after,
                    })
                    .await?;
                c.emit(Event::Line(format!(
                    "Compacted context to ~{after} tokens."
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
