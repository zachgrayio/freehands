use crate::{
    auth::Settings,
    compaction,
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
    /// Completed output for a response that supplied no text deltas.
    UnstreamedText(String),
    Thinking(String),
    Usage {
        context: u64,
        cost: Option<f64>,
    },
    Line(String),
    Retry(String),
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
    emit: Arc<dyn Fn(Event) -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>,
}
impl Control {
    /// Drain the bounded receiver concurrently with the turn, or drop it
    /// immediately if the caller doesn't need progress events.
    pub fn new() -> (Self, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel(128);
        (
            Self::observed(CancellationToken::new(), move |event| {
                let tx = tx.clone();
                async move {
                    let _ = tx.send(event).await;
                }
            }),
            rx,
        )
    }
    pub(crate) fn observed<F: Future<Output = ()> + Send + 'static>(
        cancel: CancellationToken,
        emit: impl Fn(Event) -> F + Send + Sync + 'static,
    ) -> Self {
        Self {
            emit: Arc::new(move |event| Box::pin(emit(event))),
            inbox: Arc::default(),
            cancel,
        }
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
    pub fn previews(&self) -> Vec<String> {
        let queue = self.inbox.queue.lock().unwrap();
        queue
            .iter()
            .skip(queue.len().saturating_sub(3))
            .map(|s| s.chars().take(160).take_while(|c| *c != '\n').collect())
            .collect()
    }
    pub fn restore(&self, text: String) {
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
    pub(crate) async fn emit(&self, e: Event) {
        tokio::select! {
            biased;
            _ = (self.emit)(e) => (),
            _ = self.cancel.cancelled() => (),
        }
    }
}

// These interruptions require the same transcript repair as any other error,
// but a protocol frontend can report their specific stop reasons.
#[derive(Debug)]
pub(crate) enum Limit {
    OutputTokens,
    Filtered,
    Steps,
}
impl std::fmt::Display for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OutputTokens => "Model reached its output token limit",
            Self::Filtered => "Response stopped by the provider's content filter",
            Self::Steps => "Reached 100 model steps",
        })
    }
}
impl std::error::Error for Limit {}

pub(crate) enum Outcome {
    Answer,
    Refusal,
}

pub struct Agent<R = shell::Local> {
    pub(crate) runner: R,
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
             The harness reads your edits after tool execution. \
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
    async fn credentials(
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
    async fn summarize(&mut self, c: &Control, prompt: String) -> Result<String> {
        let credentials = self.credentials(Mode::Local, None, c).await?;
        let meta = self.session.meta.clone();
        let build = move || {
            json!({"model":meta.model,"reasoning":{"effort":meta.effort},
            "input":[message("user",&prompt)],"instructions":compaction::INSTRUCTIONS,
            "tools":[],"store":false,"prompt_cache_key":meta.id})
        };
        // Never deliver summary deltas to the UI or let a steer target this request.
        let (quiet, _) = Control::new();
        let start = Instant::now();
        let mut segments = tokio::select! {
            biased;
            _=c.cancel.cancelled()=>bail!("Interrupted"),
            r=self.transport.request(&self.settings,credentials.plan,&credentials.token,build,&quiet)=>r?,
        };
        ensure!(segments.len() == 1, "Unexpected summary response count");
        let response = segments.pop().unwrap().response;
        let m = &mut self.session.meta;
        let before = m.cost;
        let context = m.context;
        m.account(&response["usage"]);
        m.context = context;
        let cost = m.cost - before;
        self.session.log("compaction_usage",json!({"model":self.session.meta.model,"usage":response["usage"],"cost_usd":cost,"duration_s":start.elapsed().as_secs_f32()})).await?;
        compaction::notes(&response)
    }
    async fn compact(&mut self, c: &Control, forced: bool) -> Result<bool> {
        let m = &self.session.meta;
        if m.mode != Mode::Local || self.transport.pending() {
            return Ok(false);
        }
        let window = self.settings.context_window;
        let (limit, keep) = m.compaction.budgets(&m.model, window);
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
            .log(
                "compaction_start",
                json!({"reason":reason,"tokens_before":size}),
            )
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
                self.session.log("compaction",json!({"archive":archive,"reason":reason,"tokens_before":size,"estimated_tokens_after":after})).await?;
                c.emit(Event::Line(format!(
                    "Compacted context to ~{after} tokens."
                )))
                .await;
                Ok(true)
            }
            Err(e) => {
                self.edits(c).await?;
                self.session
                    .log(
                        "compaction_failed",
                        json!({"reason":reason,"error":e.to_string()}),
                    )
                    .await?;
                ensure!(!c.cancel.is_cancelled(), "Interrupted");
                c.emit(Event::Line(format!("Context not compacted: {e}")))
                    .await;
                Ok(false)
            }
        }
    }
    async fn request(&mut self, c: &Control, refreshed: &mut bool) -> Result<Vec<Segment>> {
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
    pub async fn turn(&mut self, text: &str, c: &Control) -> Result<()> {
        self.turn_with_images(text.to_owned(), Vec::new(), c)
            .await
            .map(|_| ())
    }
    pub(crate) async fn turn_with_images(
        &mut self,
        text: String,
        images: Vec<String>,
        c: &Control,
    ) -> Result<Outcome> {
        let r = self.run(text, images, c).await;
        if let Err(e) = &r {
            self.transport.abort(c).await;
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
            c.emit(Event::Line(note.into())).await;
            self.session.push(message("developer", note))
        }
        Ok(())
    }
    async fn run(&mut self, text: String, images: Vec<String>, c: &Control) -> Result<Outcome> {
        let started = Instant::now();
        self.edits(c).await?;
        self.session.begin(&self.context);
        let (input, row) = crate::cpu(move || {
            let mut input = message("user", &text);
            for url in &images {
                input["content"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":"input_image", "image_url":url}));
            }
            let mut row = json!({"ts":crate::now(),"role":"user"});
            row["text"] = Value::String(text);
            row["images"] = Value::Array(images.into_iter().map(Value::String).collect());
            (input, row)
        })
        .await?;
        self.session.push(input);
        self.session.append("journal", row).await?;
        self.session.save().await?;
        let mut empty_count = 0;
        let mut refreshed = false;
        for _ in 0..100 {
            let t = Instant::now();
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            let segments = self.request(c, &mut refreshed).await?;
            let n = segments.len();
            let mut calls = vec![];
            let mut retry_empty = false;
            let mut outcome = Outcome::Answer;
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
                                if p["refusal"].is_string() {
                                    outcome = Outcome::Refusal;
                                }
                                if !self.transport.streamed_text {
                                    c.emit(Event::UnstreamedText(text.to_owned())).await;
                                }
                                s.journal("assistant", text).await?
                            }
                        }
                    }
                }
                s.meta.account(&r["usage"]);
                let compacted =
                    s.meta.mode == Mode::Api && output.iter().any(|v| v["type"] == "compaction");
                if compacted {
                    c.emit(Event::Line(
                        "Server compacted context. Next response will refresh usage.".into(),
                    ))
                    .await;
                }
                c.emit(Event::Usage {
                    context: s.meta.context,
                    cost: (!s.meta.cost_unknown).then_some(s.meta.cost),
                })
                .await;
                // A successful transport is not a successful turn. Keep the same input for
                // an empty final reply, without replaying tools or losing charged usage.
                let last = i + 1 == n && calls.is_empty();
                retry_empty = last && !answered;
                if !retry_empty {
                    s.accept(id, output, last);
                } else if s.meta.mode == Mode::Api
                    && (compacted || i > 0 || segment.before.is_some())
                {
                    // Continue from the committed steer or compaction, never resend its input.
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
                        "usage": r["usage"], "cost_usd": s.meta.cost, "server_compacted":compacted
                    }),
                )
                .await?;
            }
            self.session.save().await?;
            self.transport.recorded();
            if retry_empty {
                empty_count += 1;
                ensure!(
                    empty_count < 3,
                    "No final answer in 3 consecutive responses"
                );
                c.emit(Event::Retry(
                    "Empty reply. Requesting the answer again.".into(),
                ))
                .await;
                continue;
            }
            empty_count = 0;
            if calls.is_empty() {
                ensure!(!self.transport.pending(), "Pending steer without tools");
                return Ok(outcome);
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
                    c.emit(Event::Line(format!("↳ {text}"))).await;
                }
            }
            self.session.save().await?;
        }
        Err(Limit::Steps.into())
    }
}
