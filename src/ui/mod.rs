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
    agent::{Agent, Control, Event as Update},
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
    quitting: bool,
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
    let home = settings.home.clone();
    let cwd = session.meta.cwd.clone();
    let (theme, trust, root) = tokio::task::spawn_blocking(move || -> Result<_> {
        let theme = freehand::config(&home)?["theme"]
            .as_str()
            .and_then(|s| Theme::from_str(s, true).ok())
            .unwrap_or_default();
        Ok((theme, workspace::trust(&home, &cwd)?, workspace::root(&cwd)))
    })
    .await??;
    let home = settings.home.clone();
    let cwd = session.meta.cwd.clone();
    let mut prompt = Prompt::default();
    let trusted = if let Some(t) = trust {
        t
    } else {
        loop {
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
        }
    };
    let ctx = tokio::task::spawn_blocking(move || {
        if trust.is_none() {
            workspace::set_trust(&home, &cwd, trusted)?;
        }
        Context::discover(&home, &cwd, trusted)
    })
    .await??;
    let host = reqwest::Url::parse(&settings.base)?
        .host_str()
        .unwrap_or_default()
        .to_string();
    let agent = Agent::new(settings, session, ctx.block);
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
    ui.prompt.set("");
    if let Err(e) = ui.open(&agent, resume, trusted, &mut keys, term).await {
        if ui.quitting {
            return Ok(());
        }
        return Err(e);
    }
    ui.run(agent, &mut keys, term).await
}
impl Ui {
    async fn route(a: &Agent) -> Result<(bool, String)> {
        let m = &a.session.meta;
        let plan = a.settings.plan_async(m.mode).await?;
        let route = format!(
            "{} · {} · {} · {}",
            m.model,
            m.effort,
            m.mode.name(),
            if plan { "ChatGPT H2" } else { "API WS" }
        );
        Ok((plan, route))
    }
    async fn status(&mut self, a: &Agent) -> Result<()> {
        let m = &a.session.meta;
        (self.plan, self.route) = Self::route(a).await?;
        self.usage(m.context, (!m.cost_unknown).then_some(m.cost));
        Ok(())
    }
    fn usage(&mut self, context: u64, cost: Option<f64>) {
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
        tokio::pin!(work);
        let (control, _) = Control::new();
        let start = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        self.feed.phase = "Working".into();
        self.feed.bytes = 0;
        loop {
            tokio::select! {
                result = &mut work => return result,
                _ = tick.tick() => self.draw(term, Some((&control, start)))?,
                event = next_event(keys) => {
                    let input = match event {Some(Ok(e))=>self.prompt.input(e), _=>Input::Quit};
                    match input {
                        Input::Quit => {self.quitting = true; bail!("Interrupted")},
                        Input::Cancel => bail!("Interrupted"),
                        Input::Scroll(m) => self.feed.scroll(m),
                        Input::Submit(s) => self.prompt.set(&s),
                        _ => (),
                    }
                }
            }
        }
    }
    async fn open(
        &mut self,
        a: &Agent,
        resume: bool,
        trusted: bool,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let s = &a.session;
        let path = s.dir.join("journal.jsonl");
        let cwd = s.meta.cwd.clone();
        let home = a.settings.home.clone();
        let route = Self::route(a).await?.1;
        let stop = tokio_util::sync::CancellationToken::new();
        let _guard = stop.clone().drop_guard();
        let mut feed = self
            .wait(keys, term, async move {
                tokio::task::spawn_blocking(move || -> Result<Feed> {
                    use std::io::{BufRead, BufReader, Read};
                    let mut feed = Feed::default();
                    feed.banner(&route, &cwd.display().to_string(), trusted);
                    if resume && let Ok(file) = std::fs::File::open(path) {
                        let mut reader = BufReader::new(file);
                        let mut line = Vec::new();
                        while !stop.is_cancelled() {
                            line.clear();
                            let n = reader
                                .by_ref()
                                .take((32 << 20) + 1)
                                .read_until(b'\n', &mut line)?;
                            if n == 0 {
                                break;
                            }
                            ensure!(n <= 32 << 20, "Journal entry too large");
                            let Ok(row) = serde_json::from_slice::<Value>(&line) else {
                                continue;
                            };
                            let text = row["text"].as_str().unwrap_or_default();
                            match row["role"].as_str() {
                                Some("assistant") => feed.markdown(text),
                                Some("user") => feed.user(text),
                                Some("tool") => feed.tool(text),
                                _ => feed.line(text),
                            }
                        }
                    }
                    Ok(feed)
                })
                .await?
            })
            .await?;
        if trusted != self.trusted {
            let cwd = s.meta.cwd.clone();
            tokio::task::spawn_blocking(move || workspace::set_trust(&home, &cwd, trusted))
                .await??;
        }
        if resume {
            feed.line(format!("Resumed · {}", s.meta.summary(self.window)))
        }
        self.feed = feed;
        self.trusted = trusted;
        self.baseline = None;
        self.last = Changes::default();
        self.prompt.models.clear();
        self.status(a).await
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
        mut a: Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let cwd = a.session.meta.cwd.clone();
        let stop = tokio_util::sync::CancellationToken::new();
        let _guard = stop.clone().drop_guard();
        let worker = stop.clone();
        let mut index = tokio::task::spawn_blocking(move || workspace::files(&cwd, &worker));
        let mut indexing = true;
        let mut models = tokio::task::JoinSet::new();
        loop {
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
                Input::Cancel => models.abort_all(),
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
                        stop.cancel();
                        let quit;
                        (a, quit) = self.busy(a, keys, term, text).await?;
                        if quit {
                            break;
                        }
                    } else {
                        match self.command(&mut a, &s, keys, term).await {
                            Ok(true) => break,
                            Ok(false) => self.status(&a).await?,
                            Err(_) if self.quitting => break,
                            Err(e) => self.feed.line(format!("Error: {e:#}")),
                        }
                    }
                }
                _ => (),
            }
        }
        models.shutdown().await;
        Ok(())
    }
    fn batch(&mut self, events: &mut tokio::sync::mpsc::Receiver<Update>) {
        let start = Instant::now();
        let mut text = String::new();
        for _ in 0..128 {
            let Ok(event) = events.try_recv() else { break };
            if let Update::Text(delta) = event {
                text.push_str(&delta);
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
    async fn busy(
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
            let cwd = a.session.meta.cwd.clone();
            let turn = control.clone();
            let mut job = tokio::spawn(async move {
                let dir = cwd.clone();
                let stop = turn.cancel.clone();
                let before = match previous.take() {
                    Some(snapshot) => snapshot,
                    None => Arc::new(
                        tokio::task::spawn_blocking(move || workspace::scan(&dir, &stop)).await?,
                    ),
                };
                if turn.cancel.is_cancelled() {
                    turn.restore(text);
                    return Ok::<_, anyhow::Error>((a, None, Err(anyhow::anyhow!("Interrupted"))));
                }
                let result = a.turn(&text, &turn).await;
                let stop = turn.cancel;
                let changes = tokio::task::spawn_blocking(move || {
                    if stop.is_cancelled() {
                        return None;
                    }
                    let after = Arc::new(workspace::scan(&cwd, &stop));
                    let edits = workspace::compare(&before, &after, &stop);
                    let files = after.keys().cloned().collect::<Vec<_>>();
                    (!stop.is_cancelled()).then_some((before, after, edits, files))
                })
                .await?;
                Ok((a, changes, result))
            });
            let (agent, changes, result) = loop {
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
            self.feed.flush();
            previous = None;
            if let Some((before, after, edits, files)) = changes {
                self.baseline.get_or_insert(before);
                previous = Some(after);
                self.prompt.files = files;
                if !edits.summary.is_empty() {
                    self.feed.line(&edits.summary)
                }
                self.last = edits;
            }
            self.status(&a).await?;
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
        Ok((a, false))
    }
    async fn command(
        &mut self,
        a: &mut Agent,
        s: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<bool> {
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
                let home = home.clone();
                tokio::task::spawn_blocking(move || {
                    freehand::configure(&home, |v| v["theme"] = json!(theme.name()))
                })
                .await??;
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
            Slash::Mcp => {
                let home = home.clone();
                let names = self
                    .wait(keys, term, async move {
                        tokio::task::spawn_blocking(move || mcp::names(&home)).await?
                    })
                    .await?;
                self.feed.line(format!("MCP servers: {}", names.join(", ")));
            }
            Slash::Diff => {
                let text = if arg == "git" {
                    self.wait(keys, term, workspace::git_diff(cwd)).await?
                } else if arg != "all" && !self.last.text.is_empty() {
                    self.last.text.clone()
                } else if let Some(base) = self.baseline.clone() {
                    let dir = cwd.clone();
                    let stop = tokio_util::sync::CancellationToken::new();
                    let _guard = stop.clone().drop_guard();
                    self.wait(keys, term, async move {
                        Ok(tokio::task::spawn_blocking(move || {
                            workspace::compare(&base, &workspace::scan(&dir, &stop), &stop).text
                        })
                        .await?)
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
                    let (home, cwd) = (home.clone(), cwd.clone());
                    self.prompt.sessions = self
                        .wait(keys, term, async move {
                            tokio::task::spawn_blocking(move || {
                                freehand::session::list(&home, &cwd)
                            })
                            .await?
                        })
                        .await?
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
                    self.wait(keys, term, a.settings.token(mode, None)).await?;
                    mode
                } else {
                    m.mode
                };
                let resume = matches!(cmd, Slash::Resume);
                let (root, dir, model, effort) =
                    (home.clone(), cwd.clone(), m.model.clone(), m.effort.clone());
                let prefix = resume.then(|| arg.to_owned());
                let next = self
                    .wait(keys, term, async move {
                        tokio::task::spawn_blocking(move || {
                            Session::open(&root, &dir, mode, model, effort, prefix.as_deref())
                        })
                        .await?
                    })
                    .await?;
                if resume {
                    self.wait(keys, term, a.settings.token(next.meta.mode, None))
                        .await?;
                }
                let trusted = if matches!(cmd, Slash::Trust) {
                    ensure!(matches!(arg, "on" | "off"), "Use /trust on|off");
                    arg == "on"
                } else {
                    self.trusted
                };
                let (home, cwd) = (home.clone(), cwd.clone());
                let context = self
                    .wait(keys, term, async move {
                        tokio::task::spawn_blocking(move || Context::discover(&home, &cwd, trusted))
                            .await?
                    })
                    .await?;
                let agent = Agent::new(a.settings.clone(), next, context.block);
                self.open(&agent, resume, trusted, keys, term).await?;
                self.prompt.commands = context.commands;
                *a = agent;
                self.feed.command(s);
            }
        }
        Ok(false)
    }
}
