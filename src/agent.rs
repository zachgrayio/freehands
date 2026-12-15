use crate::{
    auth::Settings,
    session::{Mode, Session, message, tool_output},
    shell,
    transport::{Segment, Transport},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

pub enum Event {
    Text(String),
    Thinking(String),
    Line(String),
    Waiting,
    Tool(String),
}
#[derive(Default)]
struct Inbox {
    queue: Mutex<VecDeque<String>>,
    ready: Notify,
}
#[derive(Clone)]
pub struct Control {
    inbox: Arc<Inbox>,
    pub cancel: CancellationToken,
    tx: mpsc::UnboundedSender<Event>,
}
impl Control {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Self {
                tx,
                inbox: Arc::default(),
                cancel: CancellationToken::new(),
            },
            rx,
        )
    }
    pub fn enqueue(&self, s: String) {
        self.inbox.queue.lock().unwrap().push_back(s);
        self.inbox.ready.notify_one()
    }
    pub fn recall(&self) -> Option<String> {
        self.inbox.queue.lock().unwrap().pop_back()
    }
    pub fn pop(&self) -> Option<String> {
        self.inbox.queue.lock().unwrap().pop_front()
    }
    pub fn queued(&self) -> Vec<String> {
        self.inbox.queue.lock().unwrap().iter().cloned().collect()
    }
    pub(crate) fn restore(&self, text: String) {
        self.inbox.queue.lock().unwrap().push_front(text);
        self.inbox.ready.notify_one()
    }
    pub(crate) async fn next(&self) -> String {
        loop {
            if let Some(s) = self.pop() {
                return s;
            }
            self.inbox.ready.notified().await
        }
    }
    pub(crate) fn emit(&self, e: Event) {
        let _ = self.tx.send(e);
    }
}

pub struct Agent<R = shell::Local> {
    runner: R,
    pub session: Session,
    pub settings: Settings,
    transport: Transport,
    // Detect rotations performed by another process without retaining the bearer.
    plan_digest: Option<[u8; 32]>,
    pub context: String,
}
impl Agent {
    pub fn new(settings: Settings, session: Session, context: String) -> Self {
        Self::with_runner(settings, session, context, shell::Local)
    }
}
impl<R: shell::Runner> Agent<R> {
    pub fn with_runner(settings: Settings, session: Session, context: String, runner: R) -> Self {
        Self {
            runner,
            settings,
            session,
            context,
            transport: Transport::default(),
            plan_digest: None,
        }
    }
    fn body(&self) -> Value {
        let s = &self.session;
        let mut body = s.input();
        let m = &s.meta;
        let mut instructions = String::from(
            "You are a coding assistant. Use bash to inspect and change the workspace. \
             The harness adds a usage report after each group of tool results. \
             When you finish the task, answer the user without a tool call.",
        );
        if m.mode == Mode::Local {
            instructions.push_str(&format!(
                " The file {} contains your context. Edit its items array to manage context. \
             The harness reads your edits after tool execution. \
             To view an image, add an input_image part to a user message.",
                self.runner.transcript(&s.dir).display()
            ));
        }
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
        body
    }
    async fn request(&mut self, c: &Control, refreshed: &mut bool) -> Result<Vec<Segment>> {
        let mode = self.session.meta.mode;
        let mut retry: Option<(String, &'static str)> = None;
        loop {
            let rejected = retry.as_ref().map(|(token, _)| token.as_str());
            let credentials = self.settings.credentials(mode, rejected).await?;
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
                c.emit(Event::Line(
                    "Retrying with refreshed ChatGPT credentials.".into(),
                ));
            } else if credentials.rotated || changed {
                self.session
                    .log("auth_refresh", json!({"reason":"proactive_refresh"}))
                    .await?;
            }
            c.emit(Event::Waiting);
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
                    if self.transport.pending() {
                        return Err(e);
                    }
                    match (status, self.transport.refresh_reason) {
                        (Some(400 | 422), _) if self.session.rollback() => {
                            let note = "Rejected transcript edit. Restored prior context.";
                            c.emit(Event::Line(note.into()));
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
        c.emit(Event::Tool(title.clone()));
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
        s.journal("tool", &summary).await?;
        c.emit(Event::Line(summary));
        Ok(out)
    }
    pub async fn turn(&mut self, text: &str, c: &Control) -> Result<()> {
        let r = self.run(text, c).await;
        if let Err(e) = &r {
            self.transport.abort(c);
            self.session.interrupt();
            self.session.save().await?;
            self.session
                .log("turn_interrupted", json!({"error":e.to_string()}))
                .await?;
        }
        r
    }
    async fn edits(&mut self, c: &Control) -> Result<()> {
        if let Some(note) = self.session.edits().await? {
            c.emit(Event::Line(note.into()));
            self.session.push(message("developer", note))
        }
        Ok(())
    }
    async fn run(&mut self, text: &str, c: &Control) -> Result<()> {
        let started = Instant::now();
        self.edits(c).await?;
        self.session.begin(&self.context);
        self.session.push(message("user", text));
        self.session.journal("user", text).await?;
        self.session.save().await?;
        let mut empty_count = 0;
        let mut refreshed = false;
        for _ in 0..100 {
            let t = Instant::now();
            let segments = self.request(c, &mut refreshed).await?;
            let n = segments.len();
            let mut calls = vec![];
            let mut retry_empty = false;
            for (i, segment) in segments.into_iter().enumerate() {
                let s = &mut self.session;
                if let Some(ref text) = segment.before {
                    s.journal("user", text).await?;
                    s.log("steered_message", json!({"text":text})).await?;
                    if s.meta.mode == Mode::Local {
                        s.push(message("user", text))
                    }
                }
                let r = segment.response;
                let output = r["output"].as_array().context("Missing output")?;
                let id = r["id"].as_str().context("Missing response ID")?;
                let mut answered = false;
                for v in output {
                    if v["type"] == "function_call" {
                        calls.push(v.clone())
                    } else if v["type"] == "message"
                        && v["role"] != "user"
                        && let Some(parts) = v["content"].as_array()
                    {
                        for p in parts {
                            if let Some(text) = p["text"]
                                .as_str()
                                .or(p["refusal"].as_str())
                                .filter(|t| !t.trim().is_empty())
                            {
                                answered = true;
                                s.journal("assistant", text).await?
                            }
                        }
                    }
                }
                s.meta.account(&r["usage"]);
                // A successful transport is not a successful turn. Keep the same input for
                // an empty final reply, without replaying tools or losing charged usage.
                let last = i + 1 == n && calls.is_empty();
                retry_empty = last && !answered;
                if !retry_empty {
                    s.accept(id, output, last);
                } else if s.meta.mode == Mode::Api && (i > 0 || segment.before.is_some()) {
                    // A committed steer belongs to this successor, not the old parent.
                    s.accept(id, output, false);
                    s.push(message(
                        "developer",
                        "Continue and provide the final answer.",
                    ));
                }
                s.log(
                    "api_response",
                    json!({
                        "id": id, "model": s.meta.model, "effort": s.meta.effort,
                        "mode": s.meta.mode, "tool_calls": calls.len(),
                        "ttft_s": self.transport.ttft, "duration_s": t.elapsed().as_secs_f32(),
                        "usage": r["usage"], "cost_usd": s.meta.cost
                    }),
                )
                .await?;
            }
            self.session.save().await?;
            if retry_empty {
                empty_count += 1;
                ensure!(
                    empty_count < 3,
                    "No final answer in 3 consecutive responses"
                );
                c.emit(Event::Line(
                    "Empty reply. Requesting the answer again.".into(),
                ));
                continue;
            }
            empty_count = 0;
            if calls.is_empty() {
                ensure!(!self.transport.pending(), "Pending steer without tools");
                return Ok(());
            }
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
                    c.emit(Event::Line(format!("↳ {text}")));
                }
            }
            self.session.save().await?;
        }
        bail!("Reached 100 model steps")
    }
}
