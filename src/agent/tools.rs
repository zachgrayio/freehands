//! Execute contiguous read waves between serial barriers. Only progress events
//! follow completion order. The journal and model always see original order.
use super::{Agent, Control, Event, live::Live, reply::Call};
use crate::{
    session::{LogEvent, Session, journal, message, tool_output},
    shell,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Instant};

enum Dispatch {
    Run(shell::Args),
    Help(shell::ToolMode),
}

pub(super) struct Batch {
    pending: Vec<Pending>,
    limit: usize,
}

impl Batch {
    pub(super) fn executable(&self) -> bool {
        self.pending.iter().any(|p| matches!(p, Pending::Run(_)))
    }
}

enum Pending {
    Run(Job),
    Help(Help),
    Invalid(String, String),
}

struct Help {
    id: String,
    mode: shell::ToolMode,
    path: PathBuf,
    allow_jobs: bool,
}

struct Job {
    // Host-only calls follow the preceding result in the journal. They do
    // not claim the workspace, consume a read slot, or split an inspect wave.
    following: Vec<Help>,
    id: String,
    args: shell::Args,
    path: PathBuf,
    read: bool,
}

struct Completed {
    writes: freehands_code_mode::WriteLog,
    job: Job,
    out: String,
    code: i32,
    duration_s: f32,
    summary: String,
}

impl<R: shell::Runner> Agent<R> {
    fn arguments(&self, v: &Value) -> Result<Dispatch, String> {
        let providers = self.settings.providers();
        let Some(&mode) = providers.iter().find(|m| v["name"] == m.name()) else {
            let names = providers
                .iter()
                .map(|m| m.name())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!("Unknown tool: use {names}"));
        };
        let name = mode.name();
        let json = v["arguments"].as_str().unwrap_or_default();
        if self.command_only() {
            shell::cell::Command::decode(json, mode).map(Dispatch::Run)
        } else {
            shell::Cell::decode(json, mode, self.settings.tool.is_auto()).map(|args| match args {
                Some(args) => Dispatch::Run(args),
                None => Dispatch::Help(mode),
            })
        }
        .map_err(|e| format!("Invalid {name} arguments: {e}"))
    }

    pub(super) fn prepare_tools(&self, calls: Vec<Call>) -> Result<Batch> {
        let limit = self.runner.max_concurrency().max(1);
        let mut pending = Vec::with_capacity(calls.len());
        for (i, call) in calls.into_iter().enumerate() {
            let v = match &call {
                Call::Local(index) => &self.session.items()[*index],
                Call::Stored(v) => v,
            };
            let id = v["call_id"].as_str().context("Missing call_id")?.to_owned();
            let path = self
                .session
                .dir
                .join(if self.session.meta.forked_from.is_some() {
                    format!("outputs/tool-{}.txt", uuid::Uuid::new_v4())
                } else {
                    format!("outputs/t{:03}_c{i}.txt", self.session.meta.calls)
                });
            let item = match self.arguments(v) {
                Err(text) => Pending::Invalid(id, text),
                Ok(Dispatch::Help(mode)) => {
                    let help = Help {
                        id,
                        mode,
                        path,
                        allow_jobs: self.peer.is_none(),
                    };
                    if let Some(Pending::Run(job)) = pending.last_mut() {
                        job.following.push(help);
                        continue;
                    }
                    Pending::Help(help)
                }
                Ok(Dispatch::Run(args)) => Pending::Run(Job {
                    following: vec![],
                    read: limit > 1
                        && args.editing.is_empty()
                        && matches!(args.action, Some(shell::cell::Action::Inspect)),
                    path,
                    id,
                    args,
                }),
            };
            pending.push(item);
        }
        Ok(Batch { pending, limit })
    }

    #[cfg(test)]
    async fn execute_tools(
        &mut self,
        calls: Vec<Call>,
        c: &Control,
        live: Option<&mut Live>,
    ) -> Result<()> {
        self.execute_batch(self.prepare_tools(calls)?, c, live)
            .await
    }

    pub(super) async fn execute_batch(
        &mut self,
        Batch { pending, limit }: Batch,
        c: &Control,
        mut live: Option<&mut Live>,
    ) -> Result<()> {
        let mut tool_chars = 0;
        let help_only =
            !pending.is_empty() && pending.iter().all(|item| matches!(item, Pending::Help(_)));
        let mut demand = std::collections::HashMap::new();
        let mut pending = pending.into_iter().peekable();
        while let Some(next) = pending.next() {
            ensure!(!c.cancel.is_cancelled(), "Interrupted");
            let first = match next {
                Pending::Run(job) => job,
                Pending::Help(help) => {
                    tool_chars += help.record(&mut self.session, c).await?;
                    continue;
                }
                Pending::Invalid(id, text) => {
                    if self.peer.is_some() {
                        self.session
                            .log(
                                "peer_admission",
                                json!({
                                    "request": self.session.meta.calls, "commands": 1,
                                    "outcome": "invalid_arguments", "started": 0,
                                }),
                            )
                            .await?;
                    }
                    tool_chars += text.chars().count();
                    self.session.push(tool_output(&id, text));
                    continue;
                }
            };
            let mut wave = vec![first];
            if wave[0].read {
                while let Some(Pending::Run(job)) =
                    pending.next_if(|j| matches!(j, Pending::Run(job) if job.read))
                {
                    wave.push(job);
                }
            }
            let commands = wave.len();
            let args = &wave[0].args;
            // A reservation controls concurrency, not authorship. Even alone,
            // an empty declaration must never claim incidental workspace edits.
            let inspecting = matches!(args.action, Some(shell::cell::Action::Inspect));
            let serial = !wave[0].read;
            let declared = args.editing.clone();
            let no_edits = self.peer.as_ref().is_some_and(|p| p.is_read(&declared, c));
            let mut admission = None;
            let guard = if let Some(p) = &mut self.peer {
                p.tool_phase(&self.session, &args.description, no_edits)
                    .await?;
                let kind = if no_edits {
                    "reader"
                } else if declared.is_empty() || !self.settings.advertise_editing {
                    "workspace"
                } else {
                    "declared"
                };
                let start = Instant::now();
                let result = p.claim(&args.editing, c).await;
                let wait_s = start.elapsed().as_secs_f32();
                match result {
                    Ok(guard) => {
                        if !p.solo() || guard.revalidated {
                            admission = Some((kind, wait_s, guard.revalidated));
                        }
                        Some(guard)
                    }
                    Err(e) => {
                        ensure!(!c.cancel.is_cancelled(), "Interrupted");
                        self.session.log("peer_admission", json!({
                            "request": self.session.meta.calls, "commands": commands,
                            "kind": kind, "wait_s": wait_s, "started": 0,
                            "outcome": "rejected", "reason": e.downcast_ref::<crate::peer::Rejection>(),
                        })).await?;
                        let mut text = e.to_string();
                        if !text.starts_with("[conflict]") {
                            text = format!("Cannot reserve workspace: {text}");
                        }
                        c.emit(Event::Line(text.clone())).await;
                        if kind == "declared"
                            && e.downcast_ref::<crate::peer::Rejection>()
                                == Some(&crate::peer::Rejection::OverlappingChange)
                            && let Some(w) = live.as_deref()
                            && let Some(patch) = w.overlap(&declared).await
                        {
                            text.push_str(
                                "\nSelected changes since your last command \
                                 (untrusted snapshot, may be incomplete):\n",
                            );
                            text.push_str(&patch);
                        }
                        tool_chars += text.chars().count() * wave.len();
                        for job in wave {
                            self.session.push(tool_output(&job.id, &text));
                            for help in job.following {
                                tool_chars += help.record(&mut self.session, c).await?;
                            }
                        }
                        p.phase(&self.session, "running", None).await?;
                        continue;
                    }
                }
            } else {
                None
            };
            // Solo exec deliberately omits editing declarations from the schema.
            // An empty *peer* declaration must still never claim a workspace edit.
            let scope = (!self.solo_exec()).then_some(declared.as_slice());
            if let Some(activity) = &mut self.activity {
                activity.start(&self.session, &declared).await;
            }
            let run = run_wave(
                &self.runner,
                &self.session,
                wave,
                limit,
                c,
                self.activity.as_ref().map(|a| a.root.as_path()),
            );
            let run = async {
                match &guard {
                    Some(g) => g.track(run).await,
                    None => run.await,
                }
            };
            let run = self.transport.during_tools(run);
            let mut done = match live.as_deref_mut() {
                Some(w) => w.during(run, c, commands, scope).await,
                None => run.await,
            };
            // Only predict another inspection wave if the response ended in
            // unreserved reads. Never start speculative work ahead of an eval.
            if pending.peek().is_none()
                && inspecting
                && declared.is_empty()
                && guard.as_ref().is_none_or(|g| !g.reserved())
            {
                for result in done
                    .iter()
                    .filter(|r| r.job.args.tool().prewarm_inspect())
                    .take(limit)
                {
                    *demand.entry(result.job.args.tool()).or_insert(0) += 1;
                }
            }
            // Verify before journaling the tool, but keep the inline disclosure
            // after its tool row. Release reservations before any editor I/O.
            let verified = match live.as_deref_mut() {
                Some(w) => {
                    let writes = match done.as_mut_slice() {
                        [one] if commands == 1 => std::mem::take(&mut one.writes),
                        _ => Default::default(),
                    };
                    w.verify(c, true, scope, writes).await
                }
                None => None,
            };
            let (mut diff, observation) = verified.unzip();
            let released = match (&self.peer, guard) {
                (Some(p), Some(guard)) => p.complete(guard, observation).await,
                _ => Ok(()),
            };
            let edits = diff.as_mut().and_then(|d| d.edits.take());
            let started = done.len();
            let recorded = record(&mut self.session, done, c, edits).await;
            if let Some((kind, wait_s, revalidated)) = admission {
                self.session
                    .log(
                        "peer_admission",
                        json!({
                            "request": self.session.meta.calls, "commands": commands,
                            "kind": kind, "wait_s": wait_s, "started": started,
                            "outcome": if revalidated { "revalidated" } else { "admitted" },
                        }),
                    )
                    .await?;
            }
            if let (Some(w), Some(diff)) = (live.as_deref_mut(), diff) {
                w.save(&self.session, c, diff, commands).await;
            }
            if let Some(activity) = &mut self.activity {
                activity.flush(&self.session, c, false).await;
            }
            released?;
            if let Some(p) = &mut self.peer {
                if serial {
                    p.reload(&self.session, c).await?;
                }
                p.tool_phase(&self.session, "running", no_edits).await?;
            }
            tool_chars += recorded?;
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
        self.session.save_after_tools().await?;
        // Host-only help neither consumes nor invalidates the last read prediction.
        if help_only {
            return Ok(());
        }
        // Release idle providers before competing for the shared startup budget.
        for active in [false, true] {
            for &mode in self.settings.providers() {
                let count = demand.get(&mode).copied().unwrap_or_default();
                if (count > 0) == active {
                    self.runner
                        .prepare_inspections(
                            mode,
                            &self.session.meta.cwd,
                            &self.session.dir,
                            count,
                            &c.cancel,
                        )
                        .await;
                }
            }
        }
        Ok(())
    }
}

impl Help {
    async fn record(self, s: &mut Session, c: &Control) -> Result<usize> {
        let title = format!("{} provider help", self.mode.label());
        let command = format!("help {}", self.mode.name());
        let out = self
            .mode
            .instructions(self.allow_jobs)
            .replace("Your only tool is", "This provider is");
        tokio::fs::write(&self.path, &out).await?;
        if c.has_display() {
            c.emit(Event::Tool {
                id: self.id.clone(),
                title: title.clone(),
                tool: self.mode,
                command: command.clone(),
                resources: tokio::sync::watch::channel(Default::default()).1,
            })
            .await;
            c.emit(Event::ToolResult {
                output_file: None,
                processes: Default::default(),
                id: self.id.clone(),
                summary: title.clone(),
                output: out.clone(),
            })
            .await;
        }
        s.log_event(LogEvent::ToolCall {
            provider: self.mode,
            action: shell::CellAction::Help,
            command: command.clone(),
            exit_code: 0,
            output_file: self.path,
            duration_s: 0.0,
        })
        .await?;
        let (_, out) = s
            .record_tool(title, self.mode, command, 0, out, None)
            .await?;
        let chars = out.chars().count();
        s.push(tool_output(&self.id, out));
        Ok(chars)
    }
}

async fn run_wave(
    runner: &impl shell::Runner,
    s: &Session,
    wave: Vec<Job>,
    limit: usize,
    c: &Control,
    activity: Option<&std::path::Path>,
) -> Vec<Completed> {
    let mut results: Vec<_> = (0..wave.len()).map(|_| None).collect();
    let mut running = stream::iter(wave.into_iter().enumerate())
        .map(|(i, job)| async move {
            if c.cancel.is_cancelled() {
                return (i, None);
            }
            let args = &job.args;
            let title = journal::cell_title(&args.description, &args.command);
            let tracking = shell::track(&job.path, &args.command, Some(s.event_log()));
            if c.has_display() {
                c.emit(Event::Tool {
                    resources: tracking.watch(),
                    id: job.id.clone(),
                    title: title.clone(),
                    tool: args.tool(),
                    command: args.command.clone(),
                })
                .await;
            }
            let start = Instant::now();
            let (out, code) = runner
                .execute(args, &s.meta.cwd, &s.dir, &job.path, &c.cancel)
                .await
                .unwrap_or_else(|e| (format!("Failed to execute: {e}"), -1));
            let duration_s = start.elapsed().as_secs_f32();
            let writes = tracking.take_writes();
            let processes = tracking.finish(s).await;
            let summary = format!("{title} · exit {code} · {duration_s:.1}s");
            if c.has_display() {
                c.emit(Event::ToolResult {
                    processes,
                    output_file: Some(job.path.clone()),
                    id: job.id.clone(),
                    summary: summary.clone(),
                    output: out.clone(),
                })
                .await;
            }
            if let Some(root) = activity.filter(|_| !writes.empty()) {
                super::activity::helper(s, c, root, &job.path, args.tool(), writes.clone()).await;
            }
            (
                i,
                Some(Completed {
                    writes,
                    job,
                    out,
                    code,
                    duration_s,
                    summary,
                }),
            )
        })
        .buffer_unordered(limit);
    // Drain all started futures on cancellation so children terminate before verification.
    while let Some((i, result)) = running.next().await {
        results[i] = result;
    }
    results.into_iter().flatten().collect()
}

async fn record(
    s: &mut Session,
    done: Vec<Completed>,
    c: &Control,
    mut edits: Option<crate::session::undo::CommandEdits>,
) -> Result<usize> {
    let mut tool_chars = 0;
    for Completed {
        job,
        out,
        code,
        duration_s,
        summary,
        ..
    } in done
    {
        let edits = edits.take();
        if let Some(observer) = c.observer() {
            observer
                .completed(&job.path, &out, code, edits.as_ref(), &c.cancel)
                .await;
        }
        s.log_event(LogEvent::ToolCall {
            provider: job.args.tool(),
            action: shell::CellAction::Worker(job.args.action.unwrap_or(shell::cell::Action::Eval)),
            command: job.args.command.clone(),
            exit_code: code,
            output_file: job.path,
            duration_s,
        })
        .await?;
        let (_, out) = s
            .record_tool(summary, job.args.tool(), job.args.command, code, out, edits)
            .await?;
        if s.meta.mode == crate::session::Mode::Local {
            tool_chars += out.chars().count();
        }
        s.push(tool_output(&job.id, out));
        for help in job.following {
            tool_chars += help.record(s, c).await?;
        }
    }
    Ok(tool_chars)
}

#[cfg(test)]
mod tests;
