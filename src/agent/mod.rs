//! Single-owner turn loop. Frontends interact through `Control` and `Event`.
mod control;
mod live;
mod reply;
mod request;
mod summary;
mod tools;
mod transport;

use crate::{
    auth::Settings,
    session::{LogEvent, Session, message, user_message},
    shell,
};
use anyhow::{Result, ensure};
pub(crate) use control::Observer;
pub use control::{Control, Event};
use reply::Step;
use std::time::Instant;
use transport::Transport;
pub(crate) use transport::http_builder;

// These interruptions require the same transcript repair as any other error,
// but a protocol frontend can report their specific stop reasons.
#[derive(Debug)]
pub(crate) enum Limit {
    OutputTokens,
    Filtered,
    Steps(u64),
}
impl std::fmt::Display for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OutputTokens => "Model reached its output token limit",
            Self::Filtered => "Response stopped by the provider's content filter",
            Self::Steps(n) => return write!(f, "Reached the model step limit ({n})"),
        })
    }
}
impl std::error::Error for Limit {}

pub(crate) enum Outcome {
    Answer,
    Refusal,
}

/// Single-owner coding agent combining model transport, session state, and a command runner.
pub struct Agent<R = shell::Local> {
    runner: R,
    /// Persistent session metadata, transcript, and journals.
    pub session: Session,
    /// Provider endpoints, authentication, and model settings.
    pub settings: Settings,
    transport: Transport,
    // Detect rotations performed by another process without retaining the bearer.
    plan_digest: Option<[u8; 32]>,
    /// Initial workspace context block injected into new sessions.
    pub context: String,
    /// Harness notes delivered with the next user message, after SELF edits.
    pub notes: Vec<String>,
}
impl Agent {
    /// Opt in to live local resource usage. Not part of the tool protocol or journal.
    pub fn watch_process(&mut self) -> tokio::sync::watch::Receiver<Option<shell::Running>> {
        self.runner.watch_process()
    }

    /// Create an agent using the default local Bash runner.
    pub fn new(settings: Settings, session: Session, context: String) -> Self {
        Self::with_runner(settings, session, context, shell::Local::default())
    }
}
impl<R: shell::Runner> Agent<R> {
    /// Create an agent with a custom command runner.
    pub fn with_runner(settings: Settings, session: Session, context: String, runner: R) -> Self {
        Self {
            runner,
            settings,
            session,
            context,
            transport: Transport::default(),
            plan_digest: None,
            notes: Vec::new(),
        }
    }

    /// Effective context window in tokens for metering and local compaction.
    pub fn context_window(&self) -> u64 {
        self.settings
            .context_window
            .unwrap_or_else(|| self.session.meta.window())
            .max(1)
    }
    fn append_meter(&mut self, tool_chars: usize) {
        let meta = &self.session.meta;
        let mut line = meta.meter(self.context_window());
        if meta.mode == crate::session::Mode::Local {
            if self.settings.context_window.is_none() && meta.known_window().is_none() {
                line.push_str(" | fallback window");
            }
            // The API measured the previous input. Report just the new output,
            // not a guessed total: the tool may have replaced the saved prefix.
            if tool_chars > 0 {
                line.push_str(&format!(
                    " | new tool output ~{} tokens",
                    tool_chars.div_ceil(4)
                ));
            }
        }
        self.session.push(message("developer", line));
    }
    pub(crate) fn into_runner(self) -> R {
        self.runner
    }

    /// Execute one user turn until a final assistant reply or interruption.
    pub async fn turn(&mut self, text: impl Into<String>, c: &Control) -> Result<()> {
        self.turn_with_images(text.into(), Vec::new(), c)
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
                .log_event(LogEvent::TurnInterrupted {
                    error: e.to_string(),
                })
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
        self.edits(c).await?;
        self.session.begin(&self.context);
        let (text, images) = self.session.record_user(text, images).await?;
        for note in self.notes.drain(..) {
            self.session.push(message("developer", note));
        }
        self.session.push(user_message(text, images));
        self.session.save().await?;
        let mut empty_count = 0;
        let mut refreshed = false;
        let mut steps = 0;
        let mut live = None;
        let mut gate = c.workspace.clone();
        loop {
            if let Some(limit) = self.settings.max_turns
                && steps >= limit.get()
            {
                return Err(Limit::Steps(steps).into());
            }
            steps += 1;
            let t = Instant::now();
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            let segments = self.request(c, &mut refreshed).await?;
            match self.record_reply(segments, t, c).await? {
                Step::Finished(outcome) => return Ok(outcome),
                Step::RetryEmpty => {
                    empty_count += 1;
                    ensure!(
                        empty_count < 3,
                        "No final answer in 3 consecutive responses"
                    );
                    c.emit(Event::Retry(
                        "Empty reply. Requesting the answer again.".into(),
                    ))
                    .await;
                }
                Step::Tools(calls) => {
                    empty_count = 0;
                    if let Some(mut rx) = gate.take() {
                        let _ = rx.changed().await;
                        let snapshot = rx.borrow().clone();
                        if let Some(turn) = snapshot {
                            live = Some(live::Live::new(&self.session, turn).await);
                        }
                    }
                    self.execute_tools(calls, c, live.as_mut()).await?;
                }
            }
        }
    }
}
