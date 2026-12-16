//! Terminal setup, trust prompt and loading a session into a fresh feed.
use super::{Feed, Input, Prompt, Terminal, Theme, Ui, next_event, view};
use anyhow::{Result, ensure};
use clap::ValueEnum;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    EventStream,
};
use freehand::{
    agent::Agent,
    auth::Settings,
    session::Session,
    workspace::{self, Changes, Context},
};
use serde_json::Value;

pub(crate) async fn start(
    settings: Settings,
    session: Session,
    window: u64,
    resume: bool,
) -> Result<()> {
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
    pub(super) async fn open(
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
}
