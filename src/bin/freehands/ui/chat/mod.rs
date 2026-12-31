//! One chat session. Neither rendering nor the event loop owns the host window.
mod branch;
mod browser;
mod commands;
mod composer;
mod context;
mod drawer;
mod feed;
mod history;
mod interaction;
mod live;
mod notebook;
mod prompt;
mod startup;
mod turn;
mod undo;
mod view;
mod warnings;

use super::{
    clean,
    events::{EventStream, next_event, prompt_event},
    host::{self, Terminal},
    shared::{markdown, theme},
};
use anyhow::{Context, Result};
pub(super) use feed::Feed;
use freehands::agent::{Agent, Control};
use interaction::Interaction;
use prompt::{Input, Prompt};
pub(super) use startup::drive;
use std::time::{Duration, Instant};
use theme::Theme;
pub(super) use view::status::clear as clear_status;

const DOT: char = '•';
const EMPTY_DOT: char = '◦';
pub(super) const SPINNER_TICK: Duration = Duration::from_millis(80);

pub(super) fn spinner(elapsed: Duration) -> &'static str {
    const DOTS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    DOTS[(elapsed.as_millis() / SPINNER_TICK.as_millis()) as usize % DOTS.len()]
}

// Setup and other cancellable waits show progress without accepting messages.
#[derive(Clone, Copy)]
pub(super) struct Activity<'a> {
    pub start: Instant,
    pub control: Option<&'a Control>,
}

#[derive(Default)]
pub(super) struct Ui {
    theme: Theme,
    show_cost: bool,
    preferences: super::settings::Menu,
    providers_pinned: bool,
    pending_auto: Option<freehands::agent::PreparedCodeMode>,
    code_options: crate::preferences::CodeOptions,
    feed: Feed,
    viewer: Option<Box<feed::viewer::Viewer>>,
    browser: tokio::task::JoinSet<Option<String>>,
    notebook: notebook::Notebook,
    drawer: drawer::Drawer,
    warnings: warnings::Warnings,
    drafts: super::inspector::Drafts,
    table_reports: Option<tokio::sync::mpsc::Receiver<String>>,
    peer_turns: freehands::session::undo::PeerTurns,
    prompt: Prompt,
    file_index: prompt::FileIndex,
    composer: composer::Controls,
    // Follow-ups must not wake the active transport's steering inbox.
    followups: std::collections::VecDeque<String>,
    host: String,
    project: String,
    branch: Option<branch::BranchWatch>,
    refresh_workspace: bool,
    folder: String,
    last_title: String,
    last_status: String,
    outcome: view::status::Outcome,
    interaction: Interaction,
    draw_rate: view::DrawRate,
    connection: interaction::Connection,
    model: ModelLabel,
    plan: bool,
    http: bool,
    api_context: bool,
    footer: String,
    context: context::Context,
    percent: u64,
    window: u64,
    recovery: Option<freehands::session::undo::Recovery>,
    trusted: bool,
    quitting: bool,
}
#[derive(Default)]
struct ModelLabel {
    name: String,
    effort: String,
}

impl ModelLabel {
    fn new(name: &str, effort: &str) -> Self {
        // Keep four cells reserved so changing effort doesn't shift the shortcuts.
        let filled = match effort {
            "low" => Some(1),
            "medium" => Some(2),
            "high" => Some(3),
            "xhigh" => Some(4),
            _ => None,
        };
        let effort = match filled {
            Some(n) => (0..4)
                .map(|i| if i < n { DOT } else { EMPTY_DOT })
                .collect(),
            None => feed::clean(effort),
        };
        Self {
            name: feed::clean(name),
            effort,
        }
    }
}

async fn table_report(reports: &mut Option<tokio::sync::mpsc::Receiver<String>>) -> Option<String> {
    match reports {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

impl Ui {
    async fn open_settings(&mut self, home: &std::path::Path, _term: &Terminal) {
        #[cfg(feature = "gui")]
        if let Terminal::Native { panel, .. } = _term {
            panel.settings().await;
            return;
        }
        let scope = super::settings::Scope::for_session(
            !self.prompt.notebooks.is_empty(),
            self.providers_pinned,
        );
        self.preferences.open(home, scope);
    }
    fn mentioning_active(&self) -> bool {
        self.prompt.mentioning
            && self.viewer.is_none()
            && !self.preferences.active()
            && !self.warnings.open
    }
    fn set_appearance(&mut self, appearance: theme::Appearance) {
        self.theme = appearance.theme;
        self.show_cost = appearance.show_cost;
    }
    fn applied(&mut self, applied: super::settings::Applied, busy: bool) {
        self.set_appearance(applied.appearance);
        if let Some(prepared) = applied.providers {
            self.pending_auto = Some(prepared);
            if busy {
                self.interaction
                    .notify("Auto providers will update after this turn");
            }
        } else {
            self.interaction.notify("Settings applied");
        }
    }

    // Keep the model-facing list, status and warnings on the same committed selection.
    fn sync_code_mode(&mut self, a: &Agent) {
        self.notebook.attach(a);
        self.prompt.notebooks = a.auto_notebooks().collect();
        let mode = a.settings.tool;
        let failures = a.settings.auto_failures();
        self.warnings.set_providers(failures);
        self.composer.mode = if mode.is_auto() {
            let n = self.prompt.notebooks.len();
            format!("Auto · {n}/{} ▾", n + failures.len())
        } else {
            format!("{} ▾", clean(mode.label()))
        };
    }

    async fn apply_auto(&mut self, a: &mut Agent, _term: &mut Terminal) -> bool {
        #[cfg(feature = "gui")]
        if let Terminal::Native { panel, .. } = _term
            && let Some(prepared) = panel.take_auto(&a.session.meta.id)
        {
            self.pending_auto = Some(prepared);
        }
        let Some(prepared) = self.pending_auto.take() else {
            return false;
        };
        if !a.settings.tool.is_auto() || self.providers_pinned {
            return false;
        }
        if let Err(error) = a.reload_auto(prepared).await {
            self.feed
                .line(format!("Error: Auto update failed: {error:#}"));
            return false;
        }
        self.sync_code_mode(a);
        self.drafts.retain(&self.prompt.notebooks);
        let names = self
            .prompt
            .notebooks
            .iter()
            .map(freehands::shell::ToolMode::name)
            .collect::<Vec<_>>()
            .join(", ");
        self.feed.line(format!("Auto providers · {names}"));
        #[cfg(feature = "gui")]
        _term.listen(a).await;
        true
    }
    fn attach_peers(&mut self, a: &Agent) {
        use freehands::session::undo::{PeerTurns, Snapshots};
        let view = a.peer_view();
        self.drawer.attach(view.clone());
        self.peer_turns = view
            .and_then(|rx| Some(PeerTurns::subscribe(Snapshots::new(&a.session).ok()?, rx)))
            .unwrap_or_default();
    }
    async fn status(&mut self, a: &Agent) -> Result<()> {
        let m = &a.session.meta;
        self.show_workspace(&m.cwd);
        self.plan = a.settings.plan_async(m.mode).await?;
        self.http = self.plan && !a.chatgpt_uses_websocket();
        self.model = ModelLabel::new(&m.model, &m.effort);
        self.prompt.current_model.clone_from(&self.model.name);
        self.api_context = m.mode == freehands::session::Mode::Api;
        self.window = a.context_window();
        self.context.limits = m.context_limits(self.window);
        self.usage(m.context, (!m.cost_unknown).then_some(m.cost));
        Ok(())
    }
    fn usage(&mut self, context: u64, cost: Option<f64>) {
        self.context.used = context;
        self.percent = context.saturating_mul(100) / self.window.max(1);
        self.footer = cost
            .map(|v| format!("{}${v:.3}", if self.plan { "≈" } else { "" }))
            .unwrap_or_default();
    }
    // Only use this for work that can be discarded. Commit config/session
    // changes after it returns, without dropping a half-written operation.
    async fn wait<T>(
        &mut self,
        keys: &mut EventStream,
        term: &mut Terminal,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        self.wait_for(keys, term, "Working", work)
            .await?
            .context("Interrupted")
    }

    async fn wait_for<T>(
        &mut self,
        keys: &mut EventStream,
        term: &mut Terminal,
        phase: &str,
        work: impl Future<Output = Result<T>>,
    ) -> Result<Option<T>> {
        tokio::pin!(work);
        let start = Instant::now();
        let mut tick = tokio::time::interval(turn::QUIET);
        self.feed.bytes = 0;
        loop {
            tokio::select! {
                biased;
                result = &mut work => return result.map(Some),
                ()=feed::viewer::loaded(&mut self.viewer)=>tick.reset_immediately(),
                error = feed::viewer::browser_error(&mut self.browser) => {
                    self.interaction.notify(format!("Cannot open browser: {error}"));
                    tick.reset_immediately();
                }
                _ = tick.tick() => {
                    self.feed.phase = format!("{} {phase}", spinner(start.elapsed()));
                    self.draw(term, Some(Activity { start, control: None }))?;
                }
                event = prompt_event(keys) => {
                    tick.reset_immediately();
                    let input = match event {Some(Ok(e))=>self.handle(e, false), _=>Input::Quit};
                    match input {
                        Input::Quit => {self.quitting = true; return Ok(None)},
                        Input::Cancel => return Ok(None),
                        Input::Scroll(m) => self.feed.scroll(m),
                        Input::Submit(s) | Input::Steer(s) => self.prompt.set(&s),
                        _ => (),
                    }
                }
            }
        }
    }

    async fn run(
        &mut self,
        mut a: Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
        mut initial_prompt: Option<String>,
    ) -> Result<Agent> {
        let mut cwd = a.session.meta.cwd.clone();
        let mut models = tokio::task::JoinSet::new();
        loop {
            if cwd != a.session.meta.cwd {
                cwd.clone_from(&a.session.meta.cwd);
                self.prompt.replace_files(Default::default());
                self.file_index = Default::default();
            }
            self.apply_auto(&mut a, term).await;
            self.draw(term, None)?;
            let initial = initial_prompt.is_some();
            let mentioning = self.mentioning_active();
            let input = tokio::select! {
                _ = std::future::ready(()), if initial => {
                    Input::Submit(initial_prompt.take().expect("initial prompt"))
                }
                signal = term.idle_signal() => {
                    match signal {
                        host::Signal::Appearance(appearance)=> self.set_appearance(appearance),
                        #[cfg(feature="gui")]
                        host::Signal::Auto => (),
                        #[cfg(feature="gui")]
                        host::Signal::Request(request)=>{
                            if let Terminal::Native{panel,..}=term {
                                panel.handle(request,&mut a,&mut self.feed).await;
                            }
                        }
                    }
                    continue;
                }
                applied = self.preferences.changed() => {
                    if let Some(applied)=applied {self.applied(applied, false);}
                    continue;
                }
                _ = self.warnings.log.changed() => continue,
                ()=self.drawer.changed()=>continue,
                ()=self.feed.content_loaded()=>continue,
                ()=feed::viewer::loaded(&mut self.viewer)=>continue,
                error = feed::viewer::browser_error(&mut self.browser) => {
                    self.interaction.notify(format!("Cannot open browser: {error}"));
                    continue;
                }
                Some(note) = table_report(&mut self.table_reports) => { self.feed.line(note); continue; }
                ()=branch::BranchWatch::changed(&mut self.branch)=>{
                    self.show_workspace(&cwd);
                    continue;
                }
                (title, patch) = self.peer_turns.next() => {
                    if let Err(e) = freehands::session::journal::record_diff(
                        "peer_diff", &a.session, title.clone(), patch.clone(), Default::default()
                    ).await {
                        self.interaction.notify(format!("Cannot save peer changes: {}", clean(&e.to_string())));
                    }
                    self.feed.peer_diff(&title, feed::plain_patch(patch));
                    continue;
                }
                files = self.file_index.changed(&cwd, mentioning) => {
                    self.prompt.replace_files(files?);
                    continue;
                }
                Some(r) = models.join_next() => {
                    let Ok((session, response)) = r else {continue};
                    if a.session.meta.id == session {
                        match response {
                            Ok(list) => {
                                self.prompt.models = list;
                                if self.prompt.model_picker_open { self.prompt.suggest() }
                            }
                            Err(e) => self.feed.line(format!("Cannot load models: {e}")),
                        }
                    }
                    continue;
                }
                // Clear a stale FPS reading once, without a periodic idle redraw.
                _ = tokio::time::sleep(Duration::from_secs(1)), if self.draw_rate.fps(Instant::now()).is_some() => continue,
                input=self.notebook.composer.checked()=>input,
                _ = self.prompt.expire_quit() => continue,
                _ = self.interaction.expire() => continue,
                e = prompt_event(keys), if !initial => {
                    let Some(event) = e else { break };
                    self.input(event?)
                }
            };
            match input {
                Input::SaveContext(working, auto) => {
                    match a.session.meta.save_context_limits(
                        &a.settings.home,
                        self.window,
                        working,
                        auto,
                    ) {
                        Ok(()) => {
                            self.context.dialog = None;
                            self.status(&a).await?;
                            self.interaction
                                .notify("Context settings saved for this model");
                        }
                        Err(e) => {
                            if let Some(d) = &mut self.context.dialog {
                                d.error = feed::clean(&e.to_string());
                            }
                        }
                    }
                }
                Input::Undo(restore) => match a
                    .restore(vec![restore.path.clone()], async |s| restore.apply(s).await)
                    .await
                {
                    Ok(event) => {
                        a.notes.push(format!(
                            "[harness] the user undid the file changes to {}.",
                            restore.path
                        ));
                        self.interaction.notify("File change undone");
                        self.rejected(&a.session, event).await;
                    }
                    Err(e) => self
                        .interaction
                        .notify(format!("Undo refused: {}", feed::clean(&e.to_string()))),
                },
                Input::RunCell => {
                    if Box::pin(self.run_cell(&mut a, keys, term)).await? {
                        break;
                    }
                }
                Input::Quit => break,
                Input::Cancel => models.abort_all(),
                Input::Scroll(movement) => self.feed.scroll(movement),
                Input::Submit(s) if !initial && s == "/model" && self.prompt.models.is_empty() => {
                    self.feed.command(&s);
                    let settings = a.settings.clone();
                    let id = a.session.meta.id.clone();
                    let mode = a.session.meta.mode;
                    self.prompt.set("/model ");
                    self.prompt.suggest();
                    models.abort_all();
                    models.spawn(async move { (id, settings.models(mode).await) });
                }
                Input::Submit(s) if !s.is_empty() => {
                    match if initial { Ok(s) } else { self.expand(s) } {
                        Ok(text) => {
                            let quit;
                            #[cfg(feature = "gui")]
                            term.working(true).await;
                            let pastes = if initial {
                                Vec::new()
                            } else {
                                self.prompt.take_photos(&text)
                            };
                            if !pastes.is_empty() {
                                self.prompt.set("");
                            }
                            (a, quit) = self.busy(a, keys, term, text, pastes).await?;
                            #[cfg(feature = "gui")]
                            if !quit {
                                term.listen(&a).await;
                                term.working(false).await;
                            }
                            if quit {
                                break;
                            }
                        }
                        Err(s) => match Box::pin(self.command(&mut a, &s, keys, term)).await {
                            Ok(true) => break,
                            Ok(false) => self.status(&a).await?,
                            Err(_) if self.quitting => break,
                            Err(e) => self.feed.line(format!("Error: {e:#}")),
                        },
                    }
                }
                _ => (),
            }
        }
        models.shutdown().await;
        Ok(a)
    }
}
