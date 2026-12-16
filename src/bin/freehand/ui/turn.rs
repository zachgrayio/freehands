//! Active turn scheduling, progress rendering and steering input.
use super::{Input, Terminal, Ui, feed::clean, next_event};
use anyhow::Result;
use crossterm::event::EventStream;
use freehand::{
    agent::{Agent, Control, Event as Update},
    workspace::{self, Changes, Snapshot},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

struct WorkspaceUpdate {
    before: Snapshot,
    after: Snapshot,
    edits: Changes,
    files: Vec<super::prompt::Candidate>,
}

struct CompletedTurn {
    agent: Agent,
    changes: Option<WorkspaceUpdate>,
    result: Result<()>,
}

// A turn error still returns the agent to the terminal for the next prompt.
async fn run_turn(
    mut agent: Agent,
    text: String,
    turn: Control,
    previous: Option<Snapshot>,
    baseline: Option<Arc<Snapshot>>,
) -> Result<CompletedTurn> {
    let cwd = agent.session.meta.cwd.clone();
    let before = match previous {
        Some(snapshot) => snapshot,
        None => {
            let dir = cwd.clone();
            let stop = turn.cancel.clone();
            tokio::task::spawn_blocking(move || workspace::rescan(&dir, &stop, baseline.as_deref()))
                .await?
        }
    };
    if turn.cancel.is_cancelled() {
        turn.restore(text);
        return Ok(CompletedTurn {
            agent,
            changes: None,
            result: Err(anyhow::anyhow!("Interrupted")),
        });
    }
    let result = agent.turn(text, &turn).await;
    let stop = turn.cancel;
    let changes = tokio::task::spawn_blocking(move || {
        if stop.is_cancelled() {
            return None;
        }
        let after = workspace::rescan(&cwd, &stop, Some(&before));
        let mut edits = workspace::compare(&before, &after, &stop);
        edits.text = super::feed::plain_patch(edits.text);
        let files = after.keys().cloned().map(Into::into).collect();
        (!stop.is_cancelled()).then_some(WorkspaceUpdate {
            before,
            after,
            edits,
            files,
        })
    })
    .await?;
    Ok(CompletedTurn {
        agent,
        changes,
        result,
    })
}

impl Ui {
    pub(super) fn event(&mut self, e: Update) {
        match e {
            Update::Usage { context, cost } => self.usage(context, cost),
            Update::FirstResponse(first) => self.connection.first = Some(first),
            Update::Response {
                elapsed,
                ttft,
                bytes,
            } => {
                self.connection.elapsed = Some(elapsed);
                self.connection.ttft = ttft;
                self.connection.bytes = bytes;
            }
            Update::Waiting => {
                self.connection = Default::default();
                self.feed.end_response();
                self.feed.waiting = Some(Instant::now());
                self.feed.phase = "Thinking".into()
            }
            Update::Thinking(t) => {
                self.feed.waiting = None;
                if self.feed.thinking {
                    self.feed.phase = clean(&t).chars().take(100).collect()
                }
            }
            Update::Text(t) | Update::UnstreamedText(t) => {
                self.feed.waiting = None;
                self.feed.bytes += t.len();
                self.feed.phase = "Writing".into();
                self.feed.delta(&t)
            }
            Update::Tool { title, command } => {
                self.feed.tool(&title, &command);
                self.feed.phase = "Running Bash".into();
                self.feed.waiting = None
            }
            Update::ToolResult { summary, output } => self.feed.tool_result(&summary, &output),
            Update::Steered(text) => {
                self.feed.end_response();
                self.feed.user(&text);
            }
            Update::Line(t) | Update::Retry(t) => {
                self.feed.end_response();
                self.feed.note(&t)
            }
        }
    }

    fn batch(&mut self, events: &mut tokio::sync::mpsc::Receiver<Update>) {
        let start = Instant::now();
        let mut text = String::new();
        for _ in 0..128 {
            let Ok(event) = events.try_recv() else { break };
            if let Update::Text(delta) = event {
                if text.is_empty() {
                    text = delta;
                } else {
                    text.push_str(&delta);
                }
            } else {
                if !text.is_empty() {
                    self.event(Update::Text(std::mem::take(&mut text)));
                }
                self.event(event);
            }
            if start.elapsed() >= Duration::from_millis(4) || text.len() >= 64 << 10 {
                break;
            }
        }
        if !text.is_empty() {
            self.event(Update::Text(text));
        }
    }
    pub(super) async fn busy(
        &mut self,
        mut a: Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
        mut text: String,
    ) -> Result<(Agent, bool)> {
        let (control, mut events) = Control::new();
        let _guard = control.cancel.clone().drop_guard();
        let mut quit = false;
        let mut previous = None;
        let mut draw_error = None;
        let mut tick = tokio::time::interval(Duration::from_millis(60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let start = Instant::now();
            self.feed.user(&text);
            self.feed.bytes = 0;
            self.feed.phase = "Recording workspace".into();
            let mut job = tokio::spawn(run_turn(
                a,
                text,
                control.clone(),
                previous.take(),
                self.baseline.clone(),
            ));
            let CompletedTurn {
                agent,
                changes,
                result,
            } = loop {
                tokio::select! {
                    r = &mut job => break r??,
                    _ = tick.tick() => {
                        self.batch(&mut events);
                        if !quit && let Err(e) = self.draw(term, Some((&control, start))) {
                            draw_error = Some(e);
                            quit = true;
                            control.cancel.cancel();
                        }
                    }
                    e = next_event(keys), if !quit => {
                        let input = match e {
                            Some(Ok(e)) => self.live_input(e, &mut tick),
                            _ => Input::Quit,
                        };
                        match input {
                            Input::Quit => { quit = true; control.cancel.cancel() }
                            Input::Cancel => control.cancel.cancel(),
                            Input::Recall => if let Some(t) = control.recall() { self.prompt.set(&t) },
                            Input::Scroll(movement) => self.feed.scroll(movement),
                            Input::Submit(s) if s == "/copy" => self.start_copy(),
                            Input::Submit(s) if !s.is_empty() => match self.expand(s) {
                                Ok(t) => control.enqueue(t),
                                Err(s) => {
                                    self.feed.line("Commands unavailable during a turn");
                                    self.prompt.set(&s)
                                }
                            },
                            _ => ()
                        }
                    }
                }
            };
            a = agent;
            if let Some(error) = draw_error {
                return Err(error);
            }
            if quit {
                return Ok((a, true));
            }
            // The sender is now idle. At most one channel capacity remains.
            while !events.is_empty() {
                self.batch(&mut events);
            }
            self.feed.end_response();
            if let Some(WorkspaceUpdate {
                before,
                after,
                edits,
                files,
            }) = changes
            {
                self.baseline.get_or_insert_with(|| Arc::new(before));
                previous = Some(after);
                self.prompt.files = files;
                self.last = if edits.text.is_empty() {
                    None
                } else {
                    let text = Arc::new(edits.text);
                    self.feed.diff(&edits.summary, text.clone(), false);
                    Some(text)
                };
            }
            self.status(&a).await?;
            if result.is_err() || control.cancel.is_cancelled() {
                self.connection = Default::default();
                self.feed.line(format!(
                    "╰─ {}",
                    result
                        .err()
                        .map(|e| format!("{e:#}"))
                        .unwrap_or_else(|| "Interrupted".into())
                ));
                let mut restore = String::new();
                while let Some(s) = control.pop() {
                    restore.push_str(&s);
                    restore.push('\n');
                }
                for line in self.prompt.area.lines() {
                    restore.push_str(line);
                    restore.push('\n');
                }
                self.prompt.set(restore.trim_end());
                break;
            }
            self.feed.line(format!(
                "╰─ ✓ Worked for {:.1}s",
                start.elapsed().as_secs_f32()
            ));
            let Some(next) = control.pop() else { break };
            text = next;
        }
        Ok((a, false))
    }
}
