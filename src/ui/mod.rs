mod theme;
use theme::Theme;
mod feed;
mod prompt;
mod view;
use anyhow::{Result, bail, ensure};
use clap::ValueEnum;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, MouseEventKind,
};
use feed::Feed;
use freehand::{
    agent::{Agent, Control},
    auth::Settings,
    mcp,
    session::{Mode, Session},
    workspace::{self, Changes, Context, Snapshot},
};
use futures_util::StreamExt;
use prompt::{Input, Prompt, Slash};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
#[derive(Default)]
struct Ui {
    theme: Theme,
    feed: Feed,
    prompt: Prompt,
    host: String,
    route: String,
    plan: bool,
    footer: String,
    percent: u64,
    window: u64,
    baseline: Option<Arc<Snapshot>>,
    last: Changes,
    trusted: bool,
}
type Terminal = ratatui::DefaultTerminal;
// Crossterm also reports pointer motion when capture is enabled. Don't redraw
// the entire terminal for a mouse move, or feed it into the text editor.
async fn next_event(keys: &mut EventStream) -> Option<std::io::Result<Event>> {
    loop {
        match keys.next().await {
            Some(Ok(Event::Mouse(mouse)))
                if !matches!(
                    mouse.kind,
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                ) =>
            {
                continue;
            }
            event => return event,
        }
    }
}
pub async fn start(settings: Settings, session: Session, window: u64, resume: bool) -> Result<()> {
    let mut term = ratatui::init();
    let r = launch(&mut term, settings, session, window, resume).await;
    let _ = crossterm::execute!(
        std::io::stdout(),
        DisableMouseCapture,
        DisableBracketedPaste
    );
    ratatui::restore();
    r
}
async fn launch(
    term: &mut Terminal,
    settings: Settings,
    session: Session,
    window: u64,
    resume: bool,
) -> Result<()> {
    use crossterm::event::{Event, KeyCode, KeyModifiers};
    crossterm::execute!(std::io::stdout(), EnableBracketedPaste, EnableMouseCapture)?;
    let mut keys = EventStream::new();
    let theme = freehand::config(&settings.home)?["theme"]
        .as_str()
        .and_then(|s| Theme::from_str(s, true).ok())
        .unwrap_or_default();
    let cwd = &session.meta.cwd;
    let mut prompt = Prompt::default();
    let trusted = if let Some(t) = workspace::trust(&settings.home, cwd)? {
        t
    } else {
        let root = workspace::root(cwd);
        let decision = loop {
            term.draw(|f| {
                view::trust(
                    f,
                    theme.palette(),
                    &root.display().to_string(),
                    prompt.quit_armed(),
                )
            })?;
            let event = tokio::select! {
                _ = prompt.expire_quit() => continue,
                e = next_event(&mut keys) => e,
            };
            match event {
                Some(Ok(Event::Key(k))) => match k.code {
                    KeyCode::Char('y' | 'Y') => break true,
                    KeyCode::Char('n' | 'N') => break false,
                    KeyCode::Char('c' | 'C' | 'q')
                        if k.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        if matches!(prompt.input(Event::Key(k)), Input::Quit) {
                            return Ok(());
                        }
                    }
                    KeyCode::Esc => return Ok(()),
                    _ => (),
                },
                Some(Ok(_)) => (),
                _ => return Ok(()),
            }
        };
        workspace::set_trust(&settings.home, cwd, decision)?;
        decision
    };
    let ctx = Context::discover(&settings.home, cwd, trusted)?;
    let host = reqwest::Url::parse(&settings.base)?
        .host_str()
        .unwrap_or_default()
        .to_string();
    let mut agent = Agent::new(settings, session, ctx.block);
    let mut ui = Ui {
        theme,
        prompt: Prompt {
            commands: ctx.commands,
            ..prompt
        },
        host,
        window,
        trusted,
        ..Default::default()
    };
    ui.open(&agent, resume).await?;
    ui.run(&mut agent, &mut keys, term).await
}
impl Ui {
    fn status(&mut self, a: &Agent) -> Result<()> {
        let m = &a.session.meta;
        self.plan = a.settings.plan(m.mode)?;
        self.route = format!(
            "{} · {} · {} · {}",
            m.model,
            m.effort,
            m.mode.name(),
            if self.plan { "ChatGPT H2" } else { "API WS" }
        );
        self.usage(m.context, (!m.cost_unknown).then_some(m.cost));
        Ok(())
    }
    fn usage(&mut self, context: u64, cost: Option<f64>) {
        self.percent = context.saturating_mul(100) / self.window.max(1);
        self.footer = cost
            .map(|v| format!("{}${v:.3}", if self.plan { "≈" } else { "" }))
            .unwrap_or_default();
    }
    async fn open(&mut self, a: &Agent, resume: bool) -> Result<()> {
        self.feed = Feed::default();
        self.baseline = None;
        self.last = Changes::default();
        self.prompt.set("");
        self.prompt.models.clear();
        self.status(a)?;
        let s = &a.session;
        self.feed
            .banner(&self.route, &s.meta.cwd.display().to_string(), self.trusted);
        if resume {
            if let Ok(raw) = tokio::fs::read_to_string(s.dir.join("journal.jsonl")).await {
                for row in raw
                    .lines()
                    .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                {
                    let text = row["text"].as_str().unwrap_or_default();
                    match row["role"].as_str() {
                        Some("assistant") => self.feed.markdown(text),
                        Some("user") => self.feed.user(text),
                        Some("tool") => self.feed.tool(text),
                        _ => self.feed.line(text),
                    }
                }
            }
            self.feed
                .line(format!("Resumed · {}", s.meta.summary(self.window)))
        }
        Ok(())
    }
    fn expand(&self, s: &str) -> Option<String> {
        let Some(raw) = s.strip_prefix('/') else {
            return Some(s.into());
        };
        let (name, args) = raw.split_once(' ').unwrap_or((raw, ""));
        if Slash::from_str(name, false).is_ok() {
            return None;
        }
        self.prompt
            .commands
            .get(name)
            .map(|t| t.replace("$ARGUMENTS", args))
    }
    async fn run(
        &mut self,
        a: &mut Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let cwd = a.session.meta.cwd.clone();
        let mut index =
            tokio::task::spawn_blocking(move || workspace::snapshot(&cwd).into_keys().collect());
        let mut indexing = true;
        let mut models = tokio::task::JoinSet::new();
        loop {
            self.status(a)?;
            self.draw(term, None)?;
            let event = tokio::select! {
                r = &mut index, if indexing => {
                    indexing = false;
                    if self.prompt.files.is_empty() {
                        self.prompt.files = r?;
                        self.prompt.suggest();
                    }
                    continue;
                }
                Some(r) = models.join_next() => {
                    let Ok((session, response)) = r else {continue};
                    if a.session.meta.id == session {
                        match response {
                            Ok(list) => {
                                self.prompt.models = list;
                                if self.prompt.area.lines()[0].starts_with("/model ") {self.prompt.suggest()}
                            }
                            Err(e) => self.feed.line(format!("Cannot load models: {e}")),
                        }
                    }
                    continue;
                }
                _ = self.prompt.expire_quit() => continue,
                e = next_event(keys) => e,
            };
            let Some(event) = event else { break };
            match self.prompt.input(event?) {
                Input::Quit => break,
                Input::Scroll(movement) => self.feed.scroll(movement),
                Input::Submit(s) if s == "/model" && self.prompt.models.is_empty() => {
                    self.feed.command(&s);
                    let settings = a.settings.clone();
                    let id = a.session.meta.id.clone();
                    let mode = a.session.meta.mode;
                    self.prompt.set("/model ");
                    models.abort_all();
                    models.spawn(async move { (id, settings.models(mode).await) });
                }
                Input::Submit(s) if !s.is_empty() => {
                    if let Some(text) = self.expand(&s) {
                        if self.busy(a, keys, term, text).await? {
                            break;
                        }
                    } else {
                        match self.command(a, &s).await {
                            Ok(true) => break,
                            Ok(false) => (),
                            Err(e) => self.feed.line(format!("Error: {e:#}")),
                        }
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
    async fn busy(
        &mut self,
        a: &mut Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
        mut text: String,
    ) -> Result<bool> {
        let (control, mut events) = Control::new();
        let mut quit = false;
        let mut tick = tokio::time::interval(Duration::from_millis(60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let start = Instant::now();
            self.feed.user(&text);
            self.feed.bytes = 0;
            self.feed.phase = "Recording workspace".into();
            let cwd = a.session.meta.cwd.clone();
            let job = async {
                let dir = cwd.clone();
                let before =
                    Arc::new(tokio::task::spawn_blocking(move || workspace::snapshot(&dir)).await?);
                let result = a.turn(&text, &control).await;
                tokio::task::spawn_blocking(move || {
                    let after = workspace::snapshot(&cwd);
                    let edits = workspace::changes(&before, &after);
                    (before, edits, after.into_keys().collect::<Vec<_>>(), result)
                })
                .await
            };
            let (before, edits, files, result) = {
                tokio::pin!(job);
                loop {
                    tokio::select! {
                        r = &mut job => break r?,
                        _ = tick.tick() => {
                            while let Ok(e) = events.try_recv() { self.event(e) }
                            self.draw(term, Some((&control, start)))?;
                        }
                        e = next_event(keys), if !quit => {
                            let input = match e {
                                Some(Ok(e)) => self.prompt.input(e),
                                _ => Input::Quit,
                            };
                            match input {
                                Input::Quit => { quit = true; control.cancel.cancel() }
                                Input::Cancel => control.cancel.cancel(),
                                Input::Recall => if let Some(t) = control.recall() { self.prompt.set(&t) },
                                Input::Scroll(movement) => self.feed.scroll(movement),
                                Input::Submit(s) if !s.is_empty() => if let Some(t) = self.expand(&s) {
                                    control.enqueue(t)
                                } else {
                                    self.feed.line("Commands unavailable during a turn");
                                    self.prompt.set(&s)
                                },
                                _ => ()
                            }
                        }
                    }
                }
            };
            while let Ok(e) = events.try_recv() {
                self.event(e)
            }
            self.feed.flush();
            self.baseline.get_or_insert(before);
            self.prompt.files = files;
            if !edits.summary.is_empty() {
                self.feed.line(&edits.summary)
            }
            self.last = edits;
            self.status(a)?;
            if quit {
                return Ok(true);
            }
            if result.is_err() || control.cancel.is_cancelled() {
                self.feed.line(format!(
                    "╰─ {}",
                    result
                        .err()
                        .map(|e| format!("{e:#}"))
                        .unwrap_or_else(|| "Interrupted".into())
                ));
                let mut restore = control.queued();
                restore.extend(self.prompt.area.lines().iter().cloned());
                self.prompt.set(restore.join("\n").trim_end());
                break;
            }
            self.feed.line(format!(
                "╰─ ✓ Worked for {:.1}s",
                start.elapsed().as_secs_f32()
            ));
            let Some(next) = control.pop() else { break };
            text = next;
        }
        Ok(false)
    }
    async fn command(&mut self, a: &mut Agent, s: &str) -> Result<bool> {
        self.feed.command(s);
        let raw = s.trim_start_matches('/');
        let (name, arg) = raw.split_once(' ').unwrap_or((raw, ""));
        let arg = arg.trim();
        let Ok(cmd) = Slash::from_str(name, false) else {
            bail!("Unknown command /{name}")
        };
        a.session
            .log("slash_command", json!({"name":name,"args":arg}))
            .await?;
        let home = &a.settings.home;
        let m = &a.session.meta;
        let cwd = &m.cwd;
        match cmd {
            Slash::Quit => return Ok(true),
            Slash::Help => self.feed.help(),
            Slash::Theme => {
                if arg.is_empty() {
                    self.prompt.set("/theme ");
                    self.prompt.suggest();
                    return Ok(false);
                }
                let theme = Theme::from_str(arg, true).map_err(anyhow::Error::msg)?;
                freehand::configure(home, |v| v["theme"] = json!(theme.name()))?;
                self.theme = theme;
                self.feed.line(format!("Theme · {}", theme.name()));
            }
            Slash::Usage => self.feed.line(format!(
                "{} · input {} (cached {} · {}%) · output {}",
                m.summary(self.window),
                m.input,
                m.cached,
                m.cached * 100 / m.input.max(1),
                m.output
            )),
            Slash::Thinking => {
                self.feed.thinking = !self.feed.thinking;
                self.feed.line(format!("Thinking: {}", self.feed.thinking))
            }
            Slash::Context => self.feed.line(if m.mode == Mode::Api {
                format!(
                    "Server-managed · last reported input: {} / {} tokens (configured window)",
                    m.context, self.window
                )
            } else {
                a.session.dir.join("transcript.json").display().to_string()
            }),
            Slash::Skills => self.feed.line(format!(
                "Skills and prompts: {}",
                self.prompt
                    .commands
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            Slash::Mcp => self
                .feed
                .line(format!("MCP servers: {}", mcp::names(home)?.join(", "))),
            Slash::Diff => {
                let text = if arg == "git" {
                    workspace::git_diff(cwd).await?
                } else if arg != "all" && !self.last.text.is_empty() {
                    self.last.text.clone()
                } else if let Some(base) = self.baseline.clone() {
                    let dir = cwd.clone();
                    tokio::task::spawn_blocking(move || {
                        workspace::changes(&base, &workspace::snapshot(&dir)).text
                    })
                    .await?
                } else {
                    "Nothing to compare yet. Send a message first.".into()
                };
                self.feed
                    .line(if text.is_empty() { "No changes" } else { &text });
            }
            Slash::Model | Slash::Effort | Slash::Mode | Slash::Resume if arg.is_empty() => {
                if matches!(cmd, Slash::Resume) {
                    self.prompt.sessions = freehand::session::list(home, cwd)?
                        .into_iter()
                        .filter(|r| r.id != m.id)
                        .map(|r| r.id)
                        .collect();
                }
                self.prompt.set(&format!("/{name} "));
                self.prompt.suggest();
                if self.prompt.menu.is_empty() {
                    self.feed.line("No choices available")
                }
            }
            Slash::Model | Slash::Effort => {
                if matches!(cmd, Slash::Model) {
                    a.session.meta.model = arg.into()
                } else {
                    ensure!(
                        matches!(arg, "low" | "medium" | "high" | "xhigh"),
                        "Expected low, medium, high or xhigh"
                    );
                    a.session.meta.effort = arg.into()
                }
                a.session.edits().await?;
                a.session.save().await?;
                self.feed.line(format!("Set {name} to {arg}"));
            }
            Slash::Trust if arg.is_empty() => self.feed.line(format!(
                "Trusted: {} · /trust on|off starts fresh",
                self.trusted
            )),
            Slash::Trust | Slash::Mode | Slash::Reset | Slash::Resume => {
                let mode = if matches!(cmd, Slash::Mode) {
                    let mode = Mode::from_str(arg, false).map_err(anyhow::Error::msg)?;
                    ensure!(mode != m.mode, "Already in that mode");
                    a.settings.token(mode, None).await?;
                    mode
                } else {
                    m.mode
                };
                let resume = matches!(cmd, Slash::Resume);
                let next = Session::open(
                    home,
                    cwd,
                    mode,
                    m.model.clone(),
                    m.effort.clone(),
                    resume.then_some(arg),
                )?;
                if resume {
                    a.settings.token(next.meta.mode, None).await?;
                }
                let trusted = if matches!(cmd, Slash::Trust) {
                    ensure!(matches!(arg, "on" | "off"), "Use /trust on|off");
                    arg == "on"
                } else {
                    self.trusted
                };
                let context = Context::discover(home, cwd, trusted)?;
                if trusted != self.trusted {
                    workspace::set_trust(home, cwd, trusted)?;
                    self.trusted = trusted;
                }
                self.prompt.commands = context.commands;
                *a = Agent::new(a.settings.clone(), next, context.block);
                self.open(a, resume).await?;
                self.feed.command(s);
            }
        }
        Ok(false)
    }
}
