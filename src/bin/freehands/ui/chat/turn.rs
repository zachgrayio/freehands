//! Active turn scheduling, progress rendering and steering input.
use super::EventStream;
use super::{Input, Terminal, Ui, feed::clean, prompt_event, view::status::Outcome};
use anyhow::Result;
use freehands::{
    agent::{Agent, Control, Event as Update},
    session::{
        journal,
        undo::{Diff, Snapshots},
    },
};
use std::time::{Duration, Instant};

// The elapsed timer and command meter need only a heartbeat. An arriving
// update brings the next frame forward; input never waits for that deadline.
pub(super) const QUIET: Duration = Duration::from_millis(200);
const STREAM: Duration = Duration::from_millis(50);

struct CompletedTurn {
    agent: Agent,
    changes: Result<Diff>,
    result: Result<()>,
}

async fn run_turn(
    mut agent: Agent,
    text: String,
    pastes: Vec<(usize, String)>,
    mut control: Control,
) -> Result<CompletedTurn> {
    // Only tool execution needs to wait for the before image.
    let previews = freehands::config(&agent.settings.home)
        .is_ok_and(|cfg| cfg["preview_ignored_edits"] == true);
    let repo = Snapshots::new(&agent.session).map(|repo| repo.with_ignored_previews(previews));
    let start = control.checkpoint(repo, &text);
    let (turn, result) = tokio::join!(start, agent.turn_with_pastes(text, pastes, &control));
    let changes = async {
        let Some(turn) = turn else {
            return Ok(Diff::default());
        };
        let mut diff = turn.finish().await?;
        for update in &diff.git_updates {
            agent
                .session
                .journal("git_update", &serde_json::to_string(update)?)
                .await?;
        }
        if !diff.text.is_empty() {
            diff.actions = journal::record_diff(
                "diff",
                &agent.session,
                "Turn edits".into(),
                diff.text.clone(),
                diff.actions,
            )
            .await?;
            diff.text = super::feed::plain_patch(diff.text);
        }
        Ok(diff)
    }
    .await;
    Ok(CompletedTurn {
        agent,
        result,
        changes,
    })
}

impl Ui {
    pub(super) fn event(&mut self, e: Update) {
        match e {
            Update::Usage { context, cost } => self.usage(context, cost),
            // Keep the last measurement through Waiting. Start a new set of
            // timings only when we have a replacement reading.
            Update::FirstResponse(first) => {
                self.connection = super::interaction::Connection {
                    first: Some(first),
                    ..Default::default()
                };
            }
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
            Update::Tool {
                id,
                title,
                command,
                tool,
                resources,
            } => {
                self.feed
                    .start_tool(id, &title, &command, tool, Some(resources));
                self.feed.tool_phase();
                self.feed.waiting = None
            }
            Update::ToolResult {
                processes,
                output_file,
                id,
                summary,
                output,
            } => {
                // A command can also initialize a repository, or run on a
                // filesystem without notifications. Retry once per batch.
                self.refresh_workspace |= self.branch.is_none();
                self.feed.complete_tool(
                    &id,
                    &summary,
                    &output,
                    processes,
                    output_file
                        .as_deref()
                        .map(|path| (self.notebook.views.as_slice(), path)),
                );
                self.feed.tool_phase();
            }
            Update::Workspace(patch) => self.feed.inline_diff(super::feed::plain_patch(patch)),
            Update::IgnoredPreviews(previews) => self.feed.ignored_previews(previews),
            Update::Checkpoints(saved) => self.feed.checkpoints(saved),
            Update::Steered(text) => {
                self.feed.end_response();
                self.feed.user_message(&text);
            }
            Update::SnapshotWarning { reason, impact } => {
                self.feed.end_response();
                self.feed.note(&format!(
                    "Warning: snapshots unavailable: {}. {impact}",
                    clean(&reason)
                ));
            }
            Update::Line(t) | Update::Retry(t) => {
                self.feed.end_response();
                self.feed.note(&t)
            }
            _ => (),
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
        mut pastes: Vec<(usize, String)>,
    ) -> Result<(Agent, bool)> {
        let (control, mut events) = Control::new();
        // Keep sampling enabled; each tool row receives its own readings.
        let _samples = a.watch_process();
        let mut views = super::live::Views::new(&a);
        let cwd = a.session.meta.cwd.clone();
        let _guard = control.cancel.clone().drop_guard();
        // Never carry an idle quit confirmation into a new turn.
        self.prompt.quit_until = None;
        self.prompt.stopping = None;
        let mut quit = false;
        let mut draw_error = None;
        loop {
            self.composer.clear();
            let start = Instant::now();
            self.feed.user(&text);
            self.feed.bytes = 0;
            self.feed.phase = "Recording workspace".into();
            let mut job = tokio::spawn(run_turn(
                a,
                text,
                std::mem::take(&mut pastes),
                control.clone(),
            ));
            let mut next = tokio::time::Instant::now();
            let mut earliest = next;
            let mut scheduled = true;
            let CompletedTurn {
                agent,
                changes,
                result,
            } = loop {
                let mentioning = self.mentioning_active();
                tokio::select! {
                    applied=self.preferences.changed()=>{
                        if let Some(applied)=applied {self.applied(applied, true);}
                        next=tokio::time::Instant::now();scheduled=true;
                    }
                    Some(note) = super::table_report(&mut self.table_reports) => {
                        self.feed.line(note);
                        next = tokio::time::Instant::now();
                        scheduled = true;
                    }
                    files = self.file_index.changed(&cwd, mentioning) => {
                        if let Ok(files) = files {
                            self.prompt.replace_files(files);
                            next = tokio::time::Instant::now();
                            scheduled = true;
                        }
                    }
                    ()=views.loaded()=>{next=tokio::time::Instant::now();scheduled=true;},
                    ()=self.drawer.changed()=>{next=tokio::time::Instant::now();scheduled=true;},
                    ()=super::feed::viewer::loaded(&mut self.viewer)=>{next=tokio::time::Instant::now();scheduled=true;},
                    error = super::feed::viewer::browser_error(&mut self.browser) => {
                        self.interaction.notify(format!("Cannot open browser: {error}"));
                        next = tokio::time::Instant::now();
                        scheduled = true;
                    }
                    ()=self.feed.content_loaded()=>{next=tokio::time::Instant::now();scheduled=true;},
                    ()=super::branch::BranchWatch::changed(&mut self.branch)=>{
                        self.show_workspace(&cwd);
                        next=tokio::time::Instant::now();
                        scheduled=true;
                    }
                    r = &mut job => break r??,
                    Some(event) = events.recv(), if !scheduled => {
                        // Leave subsequent deltas in the bounded channel for
                        // batch() to coalesce. Process the first in order even
                        // if the turn finishes before the next paint.
                        self.event(event);
                        next = earliest;
                        scheduled = true;
                    }
                    _ = tokio::time::sleep_until(next) => {
                        let now = tokio::time::Instant::now();
                        self.batch(&mut events);
                        if std::mem::take(&mut self.refresh_workspace) {
                            self.show_workspace(&cwd);
                        }
                        earliest = now + STREAM;
                        scheduled = !events.is_empty();
                        next = if scheduled {
                            earliest
                        } else if self.feed.tools_running() {
                            now + super::SPINNER_TICK
                        } else {
                            now + QUIET
                        };
                        if !quit && let Err(e) = views.draw(self, term, &control, start) {
                            draw_error = Some(e);
                            quit = true;
                            control.cancel.cancel();
                        }
                    }
                    e = prompt_event(keys), if !quit => {
                        next = tokio::time::Instant::now();
                        scheduled = true;
                        let input = match e {
                            Some(Ok(e)) => views.input(self, e),
                            _ => Input::Quit,
                        };
                        let steer = matches!(&input, Input::Steer(_));
                        match input {
                            Input::Quit => { quit = true; control.cancel.cancel() }
                            Input::Cancel => {
                                if !control.cancel.is_cancelled() && self.prompt.quit_armed() {
                                    self.prompt.stopping = Some(if self.feed.tools_running() {
                                        self.feed.tab_activity().to_owned()
                                    } else {
                                        "turn and background jobs".into()
                                    });
                                }
                                control.cancel.cancel();
                            }
                            Input::Promote(text) => control.enqueue(text),
                            Input::Recall => if let Some(t) = control.recall().or_else(||self.followups.pop_back()) { self.prompt.set(&t) },
                            Input::Scroll(movement) => self.feed.scroll(movement),
                            Input::Submit(s) | Input::Steer(s) if s == "/copy" => self.start_copy(),
                            Input::Submit(s) | Input::Steer(s) if !s.is_empty() => match self.expand(s) {
                                Ok(t) if steer => control.enqueue(t),
                                Ok(t) => self.followups.push_back(t),
                                Err(s) => views.command(self, term, &s).await,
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
            self.feed.end_tools();
            // Even a cancelled turn can leave new files. Discard a pre-turn
            // scan and schedule one fresh walk without delaying the result.
            self.file_index = Default::default();
            match changes {
                Ok(diff) => {
                    for update in diff.git_updates.iter() {
                        self.feed.git_update(update.clone(), &a.session.dir);
                    }
                    if !diff.text.is_empty() {
                        self.peer_turns.displayed(&diff);
                        self.feed.diff("Turn edits", diff.text, false);
                        self.feed.ignored_previews(diff.ignored_previews);
                        self.feed.checkpoints(diff.actions);
                    }
                }
                Err(e) => self
                    .interaction
                    .notify(format!("Snapshots: {}", clean(&e.to_string()))),
            }
            if self.apply_auto(&mut a, term).await {
                views.refresh_code(&a);
            }
            self.status(&a).await?;
            if result.is_err() || control.cancel.is_cancelled() {
                self.connection.interrupted = true;
                if !control.cancel.is_cancelled() {
                    self.outcome = Outcome::Error;
                }
                self.feed.line(format!(
                    "╰─ {}",
                    result
                        .err()
                        .map(|e| format!("{e:#}"))
                        .unwrap_or_else(|| "Interrupted".into())
                ));
                let mut restore = String::new();
                while let Some(s) = control.pop().or_else(|| self.followups.pop_front()) {
                    restore.push_str(&s);
                    restore.push('\n');
                }
                for line in self.prompt.area.lines() {
                    restore.push_str(line);
                    restore.push('\n');
                }
                let photos = std::mem::take(&mut self.prompt.photos);
                self.prompt.set(restore.trim_end());
                self.prompt.photos = photos;
                break;
            }
            self.feed.line(format!(
                "╰─ ✓ Worked for {:.1}s",
                start.elapsed().as_secs_f32()
            ));
            let Some(next) = control.pop().or_else(|| self.followups.pop_front()) else {
                self.outcome = Outcome::Done;
                break;
            };
            text = next;
        }
        if let Some(browser) = views.finish() {
            quit = Box::pin(self.continue_browsing(browser, &mut a, keys, term)).await?;
        }
        Ok((a, quit))
    }
}
