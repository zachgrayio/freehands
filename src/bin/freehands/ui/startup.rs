//! Terminal setup, trust prompt and loading a session into a fresh feed.
use super::{EventStream, Feed, Input, Prompt, Terminal, Theme, Ui, next_event, view};
use anyhow::Result;
use clap::ValueEnum;
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste};
use crossterm::event::{Event, KeyCode, KeyModifiers};
use freehands::{agent::Agent, auth::Settings, session::Session, workspace};
use std::path::{Path, PathBuf};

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

pub(crate) async fn start(
    settings: Settings,
    cwd: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
) -> Result<()> {
    #[cfg(feature = "gui")]
    if options.gui {
        let runtime = tokio::runtime::Handle::current();
        return freehands_gui::run(super::host::roster, move |display, input| {
            let keys = super::events::EventStream::new(futures_util::stream::unfold(
                input,
                |mut rx| async move { rx.recv().await.flatten().map(|event| (Ok(event), rx)) },
            ));
            // The window owns the main thread. This worker uses the existing Tokio runtime.
            runtime.block_on(drive(
                settings,
                cwd,
                options,
                model,
                effort,
                Terminal::native(display),
                keys,
            ))?;
            Ok(())
        });
    }
    let term = Terminal::Console(ratatui::init());
    let guard = TerminalGuard;
    #[cfg(windows)]
    let mouse = crossterm::event::EnableMouseCapture;
    // On ANSI terminals, request wheel/button/drag events with SGR coordinates.
    // EnableMouseCapture would also report every pointer movement (1003).
    #[cfg(not(windows))]
    let mouse = crossterm::style::Print("\x1b[?1002h\x1b[?1006h");
    crossterm::execute!(std::io::stdout(), EnableBracketedPaste, mouse)?;
    let agent = drive(
        settings,
        cwd,
        options,
        model,
        effort,
        term,
        super::events::read(),
    )
    .await?;
    drop(guard);
    if let Some(hint) = agent.as_ref().and_then(resume_hint) {
        eprintln!("{hint}");
    }
    Ok(())
}

async fn drive(
    settings: Settings,
    cwd: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
    mut term: Terminal,
    mut keys: EventStream,
) -> Result<Option<Agent>> {
    let home = &settings.home;
    let theme = freehands::config(home)?["theme"]
        .as_str()
        .and_then(|s| Theme::from_str(s, true).ok())
        .unwrap_or_default();
    term.status(theme, false);
    let prefix = match options.resume {
        Some(None) => super::browser::pick(home, &cwd, None, theme, &mut keys, &mut term).await?,
        Some(id) => id,
        None if options.latest => freehands::session::browse(home, Some(&cwd))?
            .into_iter()
            .next()
            .map(|m| m.id),
        None => None,
    };
    let resume = prefix.is_some();
    let root = home.clone();
    let mut session = tokio::task::spawn_blocking(move || match prefix {
        Some(id) => crate::sessions::resume(&root, &id),
        None => Session::open(&root, &cwd, options.memory, model, effort, None),
    })
    .await??;
    // --worktree already created a checkout. Make its session resumable even
    // if the user exits before sending a message, as the /worktree picker does.
    if options.worktree.is_some() {
        session.save().await?;
    }
    let Some((trusted, ctx)) = project(
        home,
        &session.meta.cwd,
        settings.tool,
        theme,
        &mut keys,
        &mut term,
    )
    .await?
    else {
        return Ok(None);
    };
    let host = reqwest::Url::parse(&settings.base)?
        .host_str()
        .unwrap_or_default()
        .to_string();
    let mut agent = Agent::new(settings, session, ctx.block);
    agent.join_workspace().await?;
    let mut ui = Ui {
        theme,
        prompt: Prompt {
            commands: ctx.commands,
            ..Default::default()
        },
        host,
        trusted,
        ..Default::default()
    };
    ui.prompt.set("");
    if let Err(e) = ui.open(&agent, resume, trusted, &mut keys, &mut term).await {
        if ui.quitting {
            return Ok(None);
        }
        return Err(e);
    }
    ui.run(agent, &mut keys, &mut term).await.map(Some)
}

fn resume_hint(agent: &Agent) -> Option<String> {
    use freehands::session::resolve;
    let home = &agent.settings.home;
    let id = &agent.session.meta.id;
    // Use the same prefix lookup as --resume, falling back on ambiguity.
    let short = id.get(..8)?;
    let (saved, key) = match resolve(home, short) {
        Ok(m) if m.id == *id => (m, short),
        _ => (resolve(home, id).ok()?, id.as_str()),
    };
    if saved.calls == 0 && saved.title.is_empty() {
        return None;
    }
    let mut hint = format!("Session saved · freehands --resume {key}");
    if std::env::current_dir().is_ok_and(|cwd| cwd == saved.cwd) {
        hint.push_str(" (or freehands -c for the latest here)");
    }
    Some(hint)
}

pub(super) async fn project(
    home: &Path,
    cwd: &Path,
    tool: freehands::shell::ToolMode,
    theme: Theme,
    keys: &mut EventStream,
    term: &mut Terminal,
) -> Result<Option<(bool, workspace::Context)>> {
    let (home, cwd) = (home.to_owned(), cwd.to_owned());
    let mut project = workspace::Project::new(&cwd, &freehands::config(&home)?);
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
                e = next_event(keys) => e,
            };
            match event {
                Some(Ok(Event::Key(k))) => match k.code {
                    KeyCode::Char('y' | 'Y') => break true,
                    KeyCode::Char('n' | 'N') => break false,
                    KeyCode::Char('c' | 'C' | 'q')
                        if k.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        if matches!(prompt.input(Event::Key(k)), Input::Quit) {
                            return Ok(None);
                        }
                    }
                    KeyCode::Esc => return Ok(None),
                    _ => (),
                },
                Some(Ok(_)) => (),
                _ => return Ok(None),
            }
        }
    };
    let ctx = tokio::task::spawn_blocking(move || {
        if project.trusted.is_none() {
            project.decide(&home, &cwd, trusted)?;
        }
        project.context_for(&home, &cwd, tool)
    })
    .await??;
    Ok(Some((trusted, ctx)))
}

impl Ui {
    pub(super) fn show_workspace(&mut self, cwd: &Path) {
        self.project = super::feed::clean(&cwd.display().to_string());
        if let Ok(layout) = workspace::worktree::Layout::discover(cwd)
            && let Some(branch) = layout.badge()
        {
            self.project.push_str(&format!(" · wt: {branch}"));
        }
        if let Some((start, ch)) = self.project.char_indices().rev().nth(99)
            && start > 0
        {
            self.project.replace_range(..start + ch.len_utf8(), "…");
        }
    }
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
        let model = super::ModelLabel::new(&s.meta.model, &s.meta.effort);
        let stop = tokio_util::sync::CancellationToken::new();
        let _guard = stop.clone().drop_guard();
        let mut feed = self
            .wait(keys, term, async move {
                tokio::task::spawn_blocking(move || -> Result<_> {
                    let mut feed = Feed::default();
                    feed.banner(model, &cwd.display().to_string(), trusted);
                    if resume {
                        super::history::replay(&mut feed, &dir, &stop)?;
                    }
                    Ok(feed)
                })
                .await?
            })
            .await?;
        // Only an explicit /trust changes the current folder's saved decision.
        if !resume && trusted != self.trusted {
            let (home, cwd) = (a.settings.home.clone(), s.meta.cwd.clone());
            tokio::task::spawn_blocking(move || workspace::set_trust(&home, &cwd, trusted))
                .await??;
        }
        if resume {
            let m = &s.meta;
            feed.resumed(
                super::ModelLabel::new(&m.model, &m.effort),
                m.calls,
                m.context.saturating_mul(100) / a.context_window(),
            )
        }
        self.attach_peers(a);
        #[cfg(feature = "gui")]
        term.listen(a).await;
        self.feed = feed;
        self.trusted = trusted;
        self.recovery = None;
        self.running = None;
        self.show_workspace(&s.meta.cwd);
        self.connection = Default::default();
        self.prompt.models.clear();
        self.status(a).await
    }
}
