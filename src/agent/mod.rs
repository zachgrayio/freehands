//! Single-owner turn loop. Frontends interact through `Control` and `Event`.
mod activity;
mod control;
mod live;
mod reply;
mod request;
mod summary;
mod tools;
mod transport;
mod worktree;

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
pub(crate) use transport::{ModelFailure, SubmissionTimeout, WebSocketClosed, http_builder};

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

fn reset_note(mode: shell::ToolMode) -> String {
    format!(
        "[harness] The {} notebook was reset. Previous bindings are gone. File and process effects are unchanged.",
        mode.label()
    )
}

/// A direct invocation's journal preview. This never becomes a model tool response.
#[non_exhaustive]
pub struct UserResult {
    /// Provider exit status.
    pub exit: i32,
    /// Journal summary with timing.
    pub summary: String,
    /// Bounded text preview.
    pub output: String,
    /// Same invocation identity as the published notebook cell.
    pub output_file: std::path::PathBuf,
    /// Final foreground usage and observed processes, for local display only.
    pub processes: shell::ProcessReport,
}

/// Single-owner coding agent combining model transport, session state, and a command runner.
pub struct Agent<R = shell::Local> {
    peer: Option<crate::peer::Peering>,
    // A failed move must not silently downgrade a coordinated session to solo.
    needs_join: bool,
    peering_warning: Option<String>,
    runner: R,
    activity: Option<activity::Activity>,
    selected_notebook: Option<shell::ToolMode>,
    /// Persistent session metadata, transcript, and journals.
    pub session: Session,
    /// Provider endpoints, authentication, and model settings.
    pub settings: Settings,
    transport: Transport,
    // Detect rotations performed by another process without retaining the bearer.
    plan_digest: Option<[u8; 32]>,
    /// Current workspace context, including tool-specific execution guidance.
    pub context: String,
    /// Harness notes delivered with the next user message, after SELF edits.
    pub notes: Vec<String>,
}
/// A provider validated without modifying the current notebook.
#[derive(Clone)]
pub struct PreparedCodeMode(shell::ToolMode, shell::AutoProviders);

impl PreparedCodeMode {
    /// Validate a settings draft before saving it or modifying live slots.
    /// Pass None to reset to the bundled providers.
    pub async fn auto(
        home: &std::path::Path,
        providers: impl Into<Option<Vec<shell::ToolMode>>>,
    ) -> Result<Self> {
        Ok(Self(
            shell::ToolMode::auto(),
            shell::ToolMode::auto_providers(home, providers.into(), true).await?,
        ))
    }
}

impl Agent {
    /// Safe to cancel while the provider is starting up.
    pub async fn prepare_code_mode(&self, mode: shell::ToolMode) -> Result<PreparedCodeMode> {
        if mode.is_auto() {
            return Ok(PreparedCodeMode(
                mode,
                self.settings
                    .resolve_auto(self.settings.tool.is_auto())
                    .await?,
            ));
        }
        mode.register(&self.settings.home).await?;
        shell::check_worker(mode).await?;
        Ok(PreparedCodeMode(mode, Default::default()))
    }

    /// Opt in to live local resource usage. Not part of the tool protocol or journal.
    pub fn watch_process(&mut self) -> tokio::sync::watch::Receiver<Option<shell::Running>> {
        self.runner.watch_process()
    }

    /// All enabled auto-mode Code tabs, including stateless commands.
    pub fn auto_notebooks(&self) -> impl Iterator<Item = shell::ToolMode> + '_ {
        self.settings.auto.enabled.iter().copied()
    }
    /// Select the user REPL without changing the tools available to the model.
    pub fn select_notebook(&mut self, mode: shell::ToolMode) -> Result<()> {
        ensure!(
            self.settings.tool.is_auto() && self.settings.providers().contains(&mode),
            "Choose a provider enabled in auto mode"
        );
        self.selected_notebook = Some(mode);
        Ok(())
    }
    fn provider_view(&self, mode: shell::ToolMode) -> shell::NotebookView {
        let mut view = self.runner.slot(mode).view.clone();
        view.provider = Some(mode);
        view
    }
    /// Observe only this session's selected live local notebook worker.
    pub fn notebook_view(&self) -> shell::NotebookView {
        self.provider_view(self.selected_notebook.unwrap_or(self.settings.tool))
    }
    /// Read-only handles in configured tab order. No interpreter is started.
    pub fn auto_views(&self) -> Vec<shell::NotebookView> {
        self.auto_notebooks()
            .map(|m| self.provider_view(m))
            .collect()
    }
    /// Reject delayed UI commands referring to a replaced session or runtime.
    pub fn select_view(&mut self, view: &shell::NotebookView) -> Result<()> {
        let mode = view.mode();
        ensure!(
            self.settings.providers().contains(&mode)
                && self.provider_view(mode).same_runtime(view),
            "Code mode changed"
        );
        if self.settings.tool.is_auto() {
            self.select_notebook(mode)?;
        }
        Ok(())
    }

    /// Apply a prepared Auto list between turns without changing the workspace or read budget.
    pub async fn reload_auto(
        &mut self,
        PreparedCodeMode(mode, providers): PreparedCodeMode,
    ) -> Result<()> {
        ensure!(
            mode.is_auto() && self.settings.tool.is_auto(),
            "Not an Auto session"
        );
        if providers.enabled == self.settings.auto.enabled {
            self.settings.auto.failures = providers.failures;
        } else {
            self.runner.reload_auto(&providers.enabled).await?;
            let removed: Vec<_> = self
                .settings
                .auto
                .enabled
                .iter()
                .filter(|m| !providers.enabled.contains(m))
                .map(shell::ToolMode::name)
                .collect();
            if !removed.is_empty() {
                self.notes.push(format!("[harness] Disabled Auto providers: {}. Their bindings are gone. Other notebooks are unchanged.", removed.join(", ")));
            }
            self.settings.auto = providers;
            if !self
                .selected_notebook
                .is_some_and(|m| self.settings.auto.enabled.contains(&m))
            {
                self.selected_notebook = self
                    .settings
                    .auto
                    .enabled
                    .iter()
                    .copied()
                    .find(|m| m.is_notebook())
                    .or_else(|| self.settings.auto.enabled.first().copied());
            }
            // Rebuild tool schemas on the next request, including SELF continuations.
            self.transport = Transport::default();
        }
        Ok(())
    }

    /// Change an idle interactive session's provider. Validate before stopping
    /// any live interpreter. Never replay cells into a different language.
    pub async fn switch_code_mode(
        &mut self,
        PreparedCodeMode(mode, providers): PreparedCodeMode,
        reads: usize,
        context: String,
    ) -> Result<()> {
        let old = self.settings.tool;
        if mode == old {
            if mode.is_auto() {
                self.reload_auto(PreparedCodeMode(mode, providers)).await?;
            }
            return Ok(());
        }

        if let Err(error) = async {
            self.runner.reset().await?;
            self.session.set_code_mode(mode).await
        }
        .await
        {
            self.notes.extend(
                self.settings
                    .providers()
                    .iter()
                    .copied()
                    .filter(|m| m.is_notebook())
                    .map(reset_note),
            );
            return Err(error);
        }
        self.settings.tool = mode;
        self.settings.max_parallel_reads = reads;
        self.settings.auto = providers;
        self.selected_notebook = self
            .settings
            .auto
            .enabled
            .iter()
            .copied()
            .find(|m| m.is_notebook())
            .or_else(|| self.settings.auto.enabled.first().copied());
        self.runner = shell::Local::new(reads);
        shell::Runner::configure_auto(&mut self.runner, &self.settings.auto.enabled);
        self.context = context;
        self.transport = Transport::default();
        self.notes.push(format!(
            "[harness] Code mode changed from {} to {}. Use the new tool and its current instructions. \
             Previous bindings are gone. File changes remain. Do not replay previous cells.",
            old.name(), mode.name()
        ));
        Ok(())
    }

    /// Read-only prompt prefix for the local transcript inspector.
    pub fn context_prefix(&self) -> String {
        self.local_instructions()
    }

    /// Run a user cell in this agent's actual notebook. The caller owns the
    /// idle worker; this is not a model tool response and has no call ID.
    pub async fn user_cell(
        &mut self,
        code: &str,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<i32> {
        Ok(self.user_notebook(Some(code), cancel).await?.exit)
    }

    /// Restore the top binding checkpoint without replaying any code.
    pub async fn pop_cell(&mut self, cancel: tokio_util::sync::CancellationToken) -> Result<i32> {
        Ok(self.user_notebook(None, cancel).await?.exit)
    }

    /// Run a direct cell (or pop for None) and return its display result.
    pub async fn user_notebook(
        &mut self,
        phrase: Option<&str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<UserResult> {
        use shell::Runner;
        let mode = self.notebook_view().mode();
        ensure!(
            !self.needs_join
                && (mode.is_notebook()
                    || (self.settings.tool.is_auto()
                        && phrase.is_some()
                        && self.settings.providers().contains(&mode))),
            "Open a notebook session to run a cell"
        );
        let code = phrase.unwrap_or("pop");
        let request = serde_json::json!({
            "action": if phrase.is_some() { "eval" } else { "pop" },
            "code": phrase.unwrap_or_default(),
            "description": "User REPL",
            "timeout_s": 120
        });
        let args = shell::Cell::decode_for(&request.to_string(), mode)?;
        let path = self
            .session
            .dir
            .join(format!("outputs/user-{}.txt", uuid::Uuid::new_v4()));
        let (mut control, _events) = Control::new();
        control.cancel = cancel;
        let guard = if let Some(peer) = &mut self.peer {
            peer.prepare(self.session.meta.mode).await?;
            // A user REPL cell makes no read-only promise.
            Some(peer.claim(&[".".into()], &control).await?)
        } else {
            None
        };
        let start = Instant::now();
        let _samples = self.watch_process();
        let tracking = shell::track(&path, code, Some(self.session.event_log()));
        let run = self.runner.execute(
            &args,
            &self.session.meta.cwd,
            &self.session.dir,
            &path,
            &control.cancel,
        );
        let result = match &guard {
            Some(g) => g.track(run).await,
            None => run.await,
        };
        let duration_s = start.elapsed().as_secs_f32();
        let release = if let (Some(peer), Some(guard)) = (&mut self.peer, guard) {
            peer.user_cell_finished();
            peer.complete(guard, None).await
        } else {
            Ok(())
        };
        self.notes.push(if mode.is_notebook() {
            format!("[harness] The user ran a {} cell. Notebook bindings or workspace files may have changed.", mode.name())
        } else {
            format!("[harness] The user ran a {} command. Workspace files may have changed.", mode.name())
        });
        let processes = tracking.finish(&self.session).await;
        let (output, exit_code) = result?;
        self.session
            .log_event(LogEvent::ToolCall {
                provider: mode,
                action: shell::CellAction::Worker(args.action.unwrap_or(shell::cell::Action::Eval)),
                command: code.into(),
                exit_code,
                output_file: path.clone(),
                duration_s,
            })
            .await?;
        let (summary, output) = self
            .session
            .record_tool(
                format!("User REPL · exit {exit_code} · {duration_s:.1}s"),
                mode,
                code.into(),
                exit_code,
                output,
                None,
            )
            .await?;
        release?;
        Ok(UserResult {
            processes,
            exit: exit_code,
            summary,
            output,
            output_file: path,
        })
    }

    /// Create an agent using the local tool runner.
    pub fn new(settings: Settings, session: Session, context: String) -> Self {
        let runner = shell::Local::new(settings.max_parallel_reads);
        let mut agent = Self::with_runner(settings, session, context, runner);
        if std::env::var_os("FREEHANDS_FS_ACTIVITY").is_some_and(|v| v == "1") {
            agent.activity = Some(activity::Activity::default());
        }
        agent
    }
}
impl<R: shell::Runner> Agent<R> {
    /// Create an agent with a custom command runner.
    pub fn with_runner(
        settings: Settings,
        session: Session,
        context: String,
        mut runner: R,
    ) -> Self {
        let mut notes = Vec::new();
        let mut selected_notebook = None;
        if settings.tool.is_auto() {
            runner.configure_auto(settings.providers());
            selected_notebook = settings
                .providers()
                .iter()
                .copied()
                .find(|m| m.is_notebook())
                .or_else(|| settings.providers().first().copied());
        }
        if session.meta.calls > 0 || session.meta.forked_from.is_some() {
            notes.extend(
                settings
                    .providers()
                    .iter()
                    .copied()
                    .filter(|m| m.is_notebook())
                    .map(reset_note),
            );
        }
        Self {
            peer: None,
            needs_join: false,
            peering_warning: None,
            runner,
            activity: None,
            selected_notebook,
            settings,
            session,
            context,
            transport: Transport::default(),
            plan_digest: None,
            notes,
        }
    }

    /// Whether ChatGPT requests use WebSockets on the current route.
    pub fn chatgpt_uses_websocket(&self) -> bool {
        self.settings.chatgpt_uses_websocket() && !self.transport.http_fallback
    }

    /// Attach local TUI/ACP sessions only. Custom and isolated runners never auto-join.
    pub async fn join_workspace(&mut self) -> Result<()> {
        match self.join_required().await {
            Err(e) if e.is::<crate::peer::RosterUnavailable>() => {
                self.needs_join = false;
                self.peering_warning = Some(format!(
                    "{e}. Peering disabled for this session; avoid concurrent edits."
                ));
                Ok(())
            }
            result => result,
        }
    }

    async fn join_required(&mut self) -> Result<()> {
        if self.settings.peering && self.peering_warning.is_none() && self.peer.is_none() {
            self.needs_join = true;
            self.peer = Some(crate::peer::Peering::connect(&self.session, &self.settings).await?);
            self.needs_join = false;
        }
        Ok(())
    }
    /// Explain why this session started without workspace coordination.
    pub fn peering_warning(&self) -> Option<&str> {
        self.peering_warning.as_deref()
    }
    /// Subscribe to public peer state without reading IPC on the render path.
    pub fn peer_view(&self) -> Option<tokio::sync::watch::Receiver<crate::peer::PeerView>> {
        self.peer.as_ref().map(|p| p.view.clone())
    }
    /// Handle a local /peers command.
    pub async fn peers(&mut self, arg: &str) -> Result<String> {
        self.peer
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("Peering is not enabled"))?
            .command(&self.session, arg)
            .await
    }
    /// Reserve the complete restore set before Git locks and preflight. On errors
    /// invalidate conservatively: a failed checkout can still change some paths.
    pub async fn restore<T>(
        &mut self,
        paths: Vec<String>,
        apply: impl AsyncFnOnce(&Session) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            !self.needs_join,
            "Reopen the session before restoring files"
        );
        let Some(peer) = &mut self.peer else {
            return apply(&self.session).await;
        };
        if paths.is_empty() {
            return apply(&self.session).await;
        }
        let guard = peer.restore(&paths).await?;
        let result = guard.track(apply(&self.session)).await;
        peer.complete(
            guard,
            result
                .is_ok()
                .then(|| crate::session::undo::Observation::restored(paths)),
        )
        .await?;
        result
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
        if self.solo_exec() && meta.mode == crate::session::Mode::Local {
            self.session
                .push(message("developer", meta.compact_meter()));
            return;
        }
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
    pub(crate) fn runner(&self) -> &R {
        &self.runner
    }
    pub(crate) async fn leave_workspace(&mut self) -> Result<()> {
        if let Some(peer) = self.peer.take() {
            peer.leave().await?;
        }
        Ok(())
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
        let pastes = images.into_iter().map(|url| (text.len(), url)).collect();
        self.ordered_turn(text, pastes, c).await
    }
    /// Send pasted images after their respective labels, in UTF-8 byte order.
    /// ACP and plain text turns continue to append their images after all text.
    pub async fn turn_with_pastes(
        &mut self,
        text: String,
        pastes: Vec<(usize, String)>,
        c: &Control,
    ) -> Result<()> {
        ensure!(
            pastes.iter().map(|(at, _)| at).is_sorted()
                && pastes.iter().all(|(at, _)| text.is_char_boundary(*at)),
            "Invalid image positions"
        );
        self.ordered_turn(text, pastes, c).await.map(|_| ())
    }
    async fn ordered_turn(
        &mut self,
        text: String,
        pastes: Vec<(usize, String)>,
        c: &Control,
    ) -> Result<Outcome> {
        ensure!(!self.needs_join, "Reopen the session before running a turn");
        let _boundary = self.session.fork_boundary().await?;
        if let Some(p) = &mut self.peer {
            p.phase(&self.session, "running", Some("")).await?;
        }
        // Preserve jobs across model requests, never across user turns. A
        // dropped turn also signals its jobs without cancelling the caller.
        let mut turn = c.clone();
        turn.cancel = c.cancel.child_token();
        let _guard = turn.cancel.clone().drop_guard();
        let mut solo = None;
        // The caller may drop this future while keeping the session open.
        // Release the anonymous mapping even if interrupt() never runs.
        struct Running<'a, R>(&'a mut Agent<R>);
        impl<R> Drop for Running<'_, R> {
            fn drop(&mut self) {
                self.0.session.release_tool_cache();
                // Also detach when a frontend drops the turn future.
                if let Some(activity) = &mut self.0.activity {
                    *activity = activity::Activity::default();
                }
            }
        }
        let (r, cleanup) = {
            let active = Running(self);
            let r = Box::pin(active.0.run(text, pastes, &turn, &mut solo)).await;
            let cleanup = active.0.runner.finish_turn().await;
            if let Some(activity) = &mut active.0.activity {
                activity.flush(&active.0.session, c, true).await;
            }
            (r, cleanup)
        };
        // As with a frontend-owned checkpoint, finalize even on cancellation,
        // after managed writers have stopped, before reporting an error.
        if let Some(snapshot) = solo
            && let Err(error) = snapshot.finish().await
        {
            c.emit(Event::SnapshotWarning {
                reason: error.to_string(),
                impact: "Cannot finalize solo exec undo.",
            })
            .await;
        }
        if let Err(error) = &cleanup
            && let Err(e) = self
                .session
                .log_event(LogEvent::JobCleanupFailed {
                    error: format!("{error:#}"),
                })
                .await
        {
            eprintln!("Job cleanup failed: {error:#}; logging failed: {e:#}");
        }
        let r = match (r, cleanup) {
            (result, Ok(())) => result,
            (Ok(answer), Err(cleanup)) => {
                c.emit(Event::Line(format!("Job cleanup failed: {cleanup:#}")))
                    .await;
                Ok(answer)
            }
            (Err(error), Err(cleanup)) => {
                Err(error.context(format!("Job cleanup failed: {cleanup:#}")))
            }
        };
        if let Some(p) = &mut self.peer
            && let Err(e) = p.phase(&self.session, "idle", None).await
        {
            c.emit(Event::Line(format!("Peer update failed: {e}")))
                .await;
        }
        if let Err(e) = &r {
            self.transport.abort(c).await;
            self.session.interrupt();
            self.session.save().await?;
            self.session
                .log_event(LogEvent::TurnInterrupted {
                    error: format!("{e:#}"),
                })
                .await?;
        }
        r
    }
    async fn edits(&mut self, c: &Control) -> Result<()> {
        if let Some(peer) = &mut self.peer {
            peer.reload(&self.session, c).await?;
        }
        if let Some(note) = self.session.edits().await? {
            c.emit(Event::Line(note.into())).await;
            self.session.push(message("developer", note))
        }
        Ok(())
    }
    async fn run(
        &mut self,
        text: String,
        pastes: Vec<(usize, String)>,
        c: &Control,
        solo: &mut Option<std::sync::Arc<crate::session::undo::Turn>>,
    ) -> Result<Outcome> {
        let mut label = (self.solo_exec() && c.workspace.is_none())
            .then(|| text.chars().take(200).collect::<String>());
        self.edits(c).await?;
        if self.settings.tool.is_auto() {
            ensure!(
                !self.settings.providers().is_empty(),
                "Call Settings::prepare_auto before creating the agent"
            );
        } else {
            self.settings.tool.prepare().await?;
        }
        self.session.begin_turn(&self.context, self.settings.tool);
        let (offsets, images): (Vec<_>, Vec<_>) = pastes.into_iter().unzip();
        let (text, images) = self.session.record_user(text, images).await?;
        for note in &self.notes {
            self.session.push(message("developer", note));
        }
        if self.session.meta.mode != crate::session::Mode::Api {
            self.notes.clear();
        }
        self.session.push(user_message(
            text,
            offsets.into_iter().zip(images).collect(),
        ));
        self.session.save().await?;
        let mut empty_count = 0;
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
            let mut refreshed = false;
            let segments = self.request(c, &mut refreshed).await?;
            match self.record_reply(segments, t, c).await? {
                Step::Finished(outcome) => {
                    self.notes.clear();
                    return Ok(outcome);
                }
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
                        tokio::select! {
                            _ = rx.changed() => {},
                            _ = c.cancel.cancelled() => anyhow::bail!("Interrupted"),
                        }
                        let snapshot = rx.borrow().clone();
                        if let Some(turn) = snapshot {
                            live = Some(live::Live::new(&self.session, turn).await);
                        }
                    }
                    let batch = self.prepare_tools(calls)?;
                    // Do not install a peer gate: that would change the model's schema.
                    // Only the first executable batch can establish a baseline.
                    if batch.executable()
                        && let Some(label) = label.take()
                    {
                        match live::Live::solo(&self.session, &label).await {
                            Ok((tracker, snapshot)) => {
                                live = Some(tracker);
                                *solo = Some(snapshot);
                            }
                            Err(error) => {
                                c.emit(Event::SnapshotWarning {
                                    reason: error.to_string(),
                                    impact: "This exec turn cannot be undone.",
                                })
                                .await
                            }
                        }
                    }
                    self.execute_batch(batch, c, live.as_mut()).await?;
                }
            }
        }
    }
}
