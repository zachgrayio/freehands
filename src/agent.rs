//! Single-owner turn loop. Frontends interact through `Control` and `Event`.
mod control;
mod reply;
mod request;
mod summary;
mod tools;
mod transport;

use crate::{
    auth::Settings,
    session::{Session, message},
    shell,
};
use anyhow::{Result, ensure};
pub use control::{Control, Event};
use reply::Step;
use serde_json::{Value, json};
use std::time::Instant;
use transport::Transport;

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

    pub(crate) fn into_runner(self) -> R {
        self.runner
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
        let (input, row) = crate::runtime::cpu(move || {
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
                    self.execute_tools(&calls, started, c).await?;
                }
            }
        }
        Err(Limit::Steps.into())
    }
}
