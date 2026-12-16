//! Execute a batch in order, then merge transcript edits and queued input.
use super::{Agent, Control, Event, reply::Call};
use crate::{
    session::{LogEvent, Session, message, tool_output},
    shell,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::time::Instant;

impl<R: shell::Runner> Agent<R> {
    pub(super) async fn execute_tools(
        &mut self,
        calls: Vec<Call>,
        started: Instant,
        c: &Control,
    ) -> Result<()> {
        for (i, call) in calls.into_iter().enumerate() {
            let v = match &call {
                Call::Local(index) => &self.session.items()[*index],
                Call::Stored(v) => v,
            };
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            let id = v["call_id"].as_str().context("Missing call_id")?;
            let result = Self::tool(&mut self.runner, &self.session, v, i, c).await?;
            self.session.push(tool_output(id, result));
        }
        let m = &self.session.meta;
        let cost = if m.cost_unknown {
            "cost unknown".to_owned()
        } else {
            format!("est. ${:.4}", m.cost)
        };
        let line = format!(
            "[harness] turn {} | context {} tokens | total in {} (cached {}) out {} | {cost} | {:.1} min elapsed",
            m.calls,
            m.context,
            m.input,
            m.cached,
            m.output,
            started.elapsed().as_secs_f32() / 60.0
        );
        self.session.push(message("developer", line));
        self.edits(c).await?;
        ensure!(!c.cancel.is_cancelled(), "Interrupted");
        if !self.transport.pending() {
            while let Some(text) = c.pop() {
                self.session.push(message("user", &text));
                let text = self.session.record_steer(text).await?;
                let display = format!("↳ {text}");
                self.session
                    .log_event(LogEvent::SteeredMessage { text })
                    .await?;
                c.emit(Event::Line(display)).await;
            }
        }
        self.session.save().await
    }

    async fn tool(runner: &mut R, s: &Session, v: &Value, i: usize, c: &Control) -> Result<String> {
        if v["name"] != "bash" {
            return Ok("Unknown tool".into());
        }
        let args: shell::Args =
            match serde_json::from_str(v["arguments"].as_str().unwrap_or_default()) {
                Ok(a) => a,
                Err(e) => return Ok(format!("Invalid bash arguments: {e}")),
            };
        let path = s.dir.join(format!("outputs/t{:03}_c{i}.txt", s.meta.calls));
        let title = if args.description.trim().is_empty() {
            &args.command
        } else {
            &args.description
        };
        let title: String = title
            .split_whitespace()
            .flat_map(|word| std::iter::once(' ').chain(word.chars()))
            .skip(1)
            .take(120)
            .collect();
        c.emit(Event::Tool(title.clone())).await;
        let start = Instant::now();
        let (out, code) = runner
            .execute(&args, &s.meta.cwd, &s.dir, &path, &c.cancel)
            .await
            .unwrap_or_else(|e| (format!("Failed to execute: {e}"), -1));
        let summary = format!(
            "{} · exit {code} · {:.1}s",
            title,
            start.elapsed().as_secs_f32()
        );
        s.log_event(LogEvent::ToolCall {
            command: args.command,
            exit_code: code,
            output_file: path,
            duration_s: start.elapsed().as_secs_f32(),
        })
        .await?;
        let (summary, out) = s.record_tool(summary, code, out).await?;
        c.emit(Event::Line(summary)).await;
        Ok(out)
    }
}
