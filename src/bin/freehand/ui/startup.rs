//! Terminal setup, trust prompt and loading a session into a fresh feed.
use super::{Feed, Input, Prompt, Terminal, Theme, Ui, next_event, view};
use anyhow::Result;
use clap::ValueEnum;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EventStream,
};
use freehand::{
    agent::Agent,
    auth::Settings,
    session::{
        Session,
        journal::{self, Role},
    },
    workspace,
};

// Keep reporting modes scoped to this frontend, including error returns and
// cancellation. Ratatui's restore only covers raw mode and the alternate screen.
struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(
            std::io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste
        );
        ratatui::restore();
    }
}

pub(crate) async fn start(settings: Settings, session: Session, resume: bool) -> Result<()> {
    let mut term = ratatui::init();
    let _guard = TerminalGuard;
    #[cfg(windows)]
    let mouse = crossterm::event::EnableMouseCapture;
    // On ANSI terminals, request wheel/button/drag events with SGR coordinates.
    // EnableMouseCapture would also report every pointer movement (1003).
    #[cfg(not(windows))]
    let mouse = crossterm::style::Print("\x1b[?1002h\x1b[?1006h");
    crossterm::execute!(std::io::stdout(), EnableBracketedPaste, mouse)?;
    use crossterm::event::{Event, KeyCode, KeyModifiers};
    let mut keys = EventStream::new();
    let home = settings.home.clone();
    let cwd = session.meta.cwd.clone();
    let (theme, mut project) = tokio::task::spawn_blocking(move || -> Result<_> {
        let config = freehand::config(&home)?;
        let theme = config["theme"]
            .as_str()
            .and_then(|s| Theme::from_str(s, true).ok())
            .unwrap_or_default();
        Ok((theme, workspace::Project::new(&cwd, &config)))
    })
    .await??;
    let home = settings.home.clone();
    let cwd = session.meta.cwd.clone();
    let mut prompt = Prompt::default();
    let trusted = if let Some(t) = project.trusted {
        t
    } else {
        loop {
            term.draw(|f| {
                view::trust(
                    f,
                    theme.palette(),
                    &super::feed::clean(&project.root.display().to_string()),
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
        if project.trusted.is_none() {
            project.decide(&home, &cwd, trusted)?;
        }
        project.context(&home, &cwd)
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
        trusted,
        ..Default::default()
    };
    ui.prompt.set("");
    if let Err(e) = ui.open(&agent, resume, trusted, &mut keys, &mut term).await {
        if ui.quitting {
            return Ok(());
        }
        return Err(e);
    }
    ui.run(agent, &mut keys, &mut term).await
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
        let dir = s.dir.clone();
        let cwd = s.meta.cwd.clone();
        let home = a.settings.home.clone();
        let route = Self::route(a).await?.1;
        let stop = tokio_util::sync::CancellationToken::new();
        let _guard = stop.clone().drop_guard();
        let mut feed = self
            .wait(keys, term, async move {
                tokio::task::spawn_blocking(move || -> Result<Feed> {
                    let mut feed = Feed::default();
                    feed.banner(&route, &cwd.display().to_string(), trusted);
                    if resume {
                        journal::replay(&dir, &stop, |role, text, command, output| match role {
                            Role::Assistant => feed.markdown(text),
                            Role::User => feed.user(text),
                            Role::Tool => {
                                feed.tool(text, command);
                                feed.tool_result(text, output);
                            }
                            Role::Other(_) => feed.line(text),
                        })?;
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
            feed.line(format!("Resumed · {}", s.meta.summary(a.context_window())))
        }
        self.feed = feed;
        self.trusted = trusted;
        self.baseline = None;
        self.last = None;
        self.project = super::feed::clean(&s.meta.cwd.display().to_string());
        if let Some((start, ch)) = self.project.char_indices().rev().nth(99)
            && start > 0
        {
            self.project.replace_range(..start + ch.len_utf8(), "…");
        }
        self.connection = Default::default();
        self.prompt.models.clear();
        self.status(a).await
    }
}
