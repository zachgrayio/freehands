//! Execute a batch in order, then merge transcript edits and queued input.
use super::{Agent, Control, Event};
use crate::{
    session::{message, tool_output},
    shell,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Instant;

impl<R: shell::Runner> Agent<R> {
    pub(super) async fn execute_tools(
        &mut self,
        calls: &[Value],
        started: Instant,
        c: &Control,
    ) -> Result<()> {
        for (i, v) in calls.iter().enumerate() {
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            let id = v["call_id"].as_str().context("Missing call_id")?;
            let result = self.tool(v, i, c).await?;
            self.session.push(tool_output(id, &result));
        }
        let m = &self.session.meta;
        let line = format!(
            "[harness] call {} | context {} | in {} (cached {}) | out {} | {:.1}s",
            m.calls,
            m.context,
            m.input,
            m.cached,
            m.output,
            started.elapsed().as_secs_f32()
        );
        self.session.push(message("developer", &line));
        self.edits(c).await?;
        ensure!(!c.cancel.is_cancelled(), "Interrupted");
        if !self.transport.pending() {
            while let Some(text) = c.pop() {
                self.session.push(message("user", &text));
                self.session.journal("user", &text).await?;
                self.session
                    .log("steered_message", json!({"text":text}))
                    .await?;
                c.emit(Event::Line(format!("↳ {text}"))).await;
            }
        }
        self.session.save().await
    }

    async fn tool(&mut self, v: &Value, i: usize, c: &Control) -> Result<String> {
        if v["name"] != "bash" {
            return Ok("Unknown tool".into());
        }
        let args: shell::Args =
            match serde_json::from_str(v["arguments"].as_str().unwrap_or_default()) {
                Ok(a) => a,
                Err(e) => return Ok(format!("Invalid bash arguments: {e}")),
            };
        let s = &self.session;
        let path = s.dir.join(format!("outputs/t{:03}_c{i}.txt", s.meta.calls));
        let title = if args.description.trim().is_empty() {
            &args.command
        } else {
            &args.description
        };
        let title: String = title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect();
        c.emit(Event::Tool(title.clone())).await;
        let start = Instant::now();
        let (out, code) = self
            .runner
            .execute(&args, &s.meta.cwd, &s.dir, &path, &c.cancel)
            .await
            .unwrap_or_else(|e| (format!("Failed to execute: {e}"), -1));
        let summary = format!(
            "{} · exit {code} · {:.1}s",
            title,
            start.elapsed().as_secs_f32()
        );
        s.log("tool_call",json!({"command":args.command,"exit_code":code,"output_file":path,"duration_s":start.elapsed().as_secs_f32()})).await?;
        s.append(
            "journal",
            json!({"ts":crate::now(), "role":"tool", "text":summary,
            "exit":code, "output":out}),
        )
        .await?;
        c.emit(Event::Line(summary)).await;
        Ok(out)
    }
}
