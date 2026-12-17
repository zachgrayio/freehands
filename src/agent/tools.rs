//! Execute a batch in order, then merge transcript edits and queued input.
use super::{Agent, Control, Event, live::Live, reply::Call};
use crate::{
    session::{LogEvent, Session, journal, message, tool_output},
    shell,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::time::Instant;

impl<R: shell::Runner> Agent<R> {
    pub(super) async fn execute_tools(
        &mut self,
        calls: Vec<Call>,
        c: &Control,
        mut live: Option<&mut Live>,
    ) -> Result<()> {
        let mut tool_chars = 0;
        for (i, call) in calls.into_iter().enumerate() {
            let v = match &call {
                Call::Local(index) => &self.session.items()[*index],
                Call::Stored(v) => v,
            };
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            let id = v["call_id"].as_str().context("Missing call_id")?;
            let result = Self::tool(
                &mut self.runner,
                &self.session,
                v,
                i,
                c,
                live.as_deref_mut(),
            )
            .await?;
            if self.session.meta.mode == crate::session::Mode::Local {
                tool_chars += result.chars().count();
            }
            self.session.push(tool_output(id, result));
        }
        self.append_meter(tool_chars);
        self.edits(c).await?;
        ensure!(!c.cancel.is_cancelled(), "Interrupted");
        if !self.transport.pending() {
            while let Some(text) = c.pop() {
                self.session.push(message("user", &text));
                let text = self.session.record_steer(text).await?;
                let display = text.clone();
                self.session
                    .log_event(LogEvent::SteeredMessage { text })
                    .await?;
                c.emit(Event::Steered(display)).await;
            }
        }
        self.session.save().await
    }

    async fn tool(
        runner: &mut R,
        s: &Session,
        v: &Value,
        i: usize,
        c: &Control,
        mut live: Option<&mut Live>,
    ) -> Result<String> {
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
        let title: String = journal::tool_title(title).collect();
        if c.has_display() {
            c.emit(Event::Tool {
                title: title.clone(),
                command: args.command.clone(),
            })
            .await;
        }
        let start = Instant::now();
        let run = runner.execute(&args, &s.meta.cwd, &s.dir, &path, &c.cancel);
        let (out, code) = if let Some(w) = &mut live {
            w.during(run, c).await
        } else {
            run.await
        }
        .unwrap_or_else(|e| (format!("Failed to execute: {e}"), -1));
        let summary = format!(
            "{} · exit {code} · {:.1}s",
            title,
            start.elapsed().as_secs_f32()
        );
        s.log_event(LogEvent::ToolCall {
            command: args.command.clone(),
            exit_code: code,
            output_file: path,
            duration_s: start.elapsed().as_secs_f32(),
        })
        .await?;
        let (summary, out) = s.record_tool(summary, args.command, code, out).await?;
        if c.has_display() {
            // The transcript owns the result independently of the display channel.
            c.emit(Event::ToolResult {
                summary,
                output: out.clone(),
            })
            .await;
        }
        if let Some(w) = live {
            w.finish(s, c).await;
        }
        Ok(out)
    }
}
