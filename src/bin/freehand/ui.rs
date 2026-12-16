//! Terminal state and idle event loop. Only the active turn owns the running agent.
mod commands;
mod feed;
mod prompt;
mod startup;
mod theme;
mod turn;
mod view;

use anyhow::{Result, bail};
use crossterm::event::{Event, EventStream, MouseEventKind};
use feed::Feed;
use freehand::{
    agent::{Agent, Control},
    workspace::{self, Changes, Snapshot},
};
use futures_util::StreamExt;
use prompt::{Input, Prompt};
pub(super) use startup::start;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use theme::Theme;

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
        self.window = a.context_window();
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
        let mut index = tokio::task::spawn_blocking(move || {
            workspace::files(&cwd, &worker)
                .into_iter()
                .map(Into::into)
                .collect()
        });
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
                Input::Submit(s) if !s.is_empty() => match self.expand(s) {
                    Ok(text) => {
                        stop.cancel();
                        let quit;
                        (a, quit) = self.busy(a, keys, term, text).await?;
                        if quit {
                            break;
                        }
                    }
                    Err(s) => match self.command(&mut a, &s, keys, term).await {
                        Ok(true) => break,
                        Ok(false) => self.status(&a).await?,
                        Err(_) if self.quitting => break,
                        Err(e) => self.feed.line(format!("Error: {e:#}")),
                    },
                },
                _ => (),
            }
        }
        models.shutdown().await;
        Ok(())
    }
}
