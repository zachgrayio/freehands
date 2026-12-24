//! Session startup, trust and replay for either host.
use super::{EventStream, Feed, Input, Prompt, Terminal, Theme, Ui, next_event, view};
use anyhow::Result;
use clap::ValueEnum;
use crossterm::event::{Event, KeyCode, KeyModifiers};
use freehands::{agent::Agent, auth::Settings, session::Session, workspace};
use std::path::{Path, PathBuf};

pub(in crate::ui) async fn drive(
    mut settings: Settings,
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
    let prefix = match options.resume {
        Some(None) => {
            super::browser::pick(home, &cwd, None, options.fork, theme, &mut keys, &mut term)
                .await?
        }
        Some(id) => id,
        None if options.latest => freehands::session::browse(home, Some(&cwd))?
            .into_iter()
            .next()
            .map(|m| m.id),
        None => None,
    };
    if options.fork && prefix.is_none() {
        return Ok(None);
    }
    let resume = prefix.is_some();
    let root = home.clone();
    let mut session = tokio::task::spawn_blocking(move || match prefix {
        Some(id) if options.fork => Session::fork(&root, &id),
        Some(id) => crate::sessions::resume(&root, &id),
        None => Session::open(&root, &cwd, options.memory, model, effort, None),
    })
    .await??;
    let code_options = crate::preferences::CodeOptions {
        tool: options.agent_tool,
        reads: options.parallel_reads,
    };
    let mut ui = Ui {
        code_options,
        theme,
        ..Default::default()
    };
    ui.feed.set_notebook(options.notebook.unwrap_or(true));
    ui.composer.show_ctrl_g = !keys.modified_enter;
    let prepare = async {
        (settings.tool, settings.max_parallel_reads) = code_options
            .resolve(&settings.home, session.meta.code_mode)
            .await?;
        settings.prepare_auto().await
    };
    let Some(()) = ui
        .wait_for(&mut keys, &mut term, "Preparing code modes", prepare)
        .await?
    else {
        return Ok(None);
    };
    let home = &settings.home;
    if code_options.tool.is_none() {
        session.meta.code_mode = Some(settings.tool);
    }
    // --worktree already created a checkout. Make its session resumable even
    // if the user exits before sending a message, as the /worktree picker does.
    if options.worktree.is_some() {
        session.save().await?;
    }
    // A new checkout can wait at the trust prompt before the agent exists.
    // Publish its identity now, without enabling actions or saving extra state.
    #[cfg(feature = "gui")]
    if (!resume || options.fork)
        && let Terminal::Native { panel, .. } = &term
    {
        panel.opening(&session.meta).await;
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
    #[cfg(feature = "gui")]
    if options.gui && !resume && options.worktree.is_none() {
        // Even an empty session can be stopped and started from the sidebar.
        session.save().await?;
    }
    let host = reqwest::Url::parse(&settings.base)?
        .host_str()
        .unwrap_or_default()
        .to_string();
    let mut agent = Agent::new(settings, session, ctx.block);
    agent.join_workspace().await?;
    ui.prompt.commands = ctx.commands;
    ui.host = host;
    ui.trusted = trusted;
    ui.prompt.set("");
    if let Err(e) = ui.open(&agent, resume, trusted, &mut keys, &mut term).await {
        if ui.quitting {
            return Ok(None);
        }
        return Err(e);
    }
    ui.offer_optional_modes(&agent.settings.home, agent.settings.tool);
    ui.run(agent, &mut keys, &mut term, options.initial_prompt)
        .await
        .map(Some)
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
        match term {
            Terminal::Console(console, _) => view::status::trust(console.backend_mut()),
            #[cfg(feature = "gui")]
            Terminal::Native { .. } => {}
        }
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
    // A boot hint, not a modal or a request to install user-supplied drop-ins.
    pub(super) fn offer_optional_modes(&mut self, home: &Path, mode: freehands::shell::ToolMode) {
        if !mode.is_auto() {
            return;
        }
        let names = self
            .prompt
            .pending_modes
            .iter()
            .filter(|p| p.directory != p.mode.directory(home) && !p.mode.registered())
            .map(|p| p.mode.name())
            .collect::<Vec<_>>()
            .join(", ");
        if !names.is_empty() {
            self.feed.line(format!("Optional code modes: {names} · Install via mise in /settings → auto_providers or use /code NAME"));
        }
    }

    pub(super) fn show_workspace(&mut self, cwd: &Path) {
        self.folder =
            super::feed::clean(&cwd.file_name().unwrap_or(cwd.as_os_str()).to_string_lossy());
        self.project = super::feed::clean(&cwd.display().to_string());
        let layout = workspace::worktree::Layout::discover(cwd).ok();
        super::branch::BranchWatch::follow(
            &mut self.branch,
            layout.as_ref().map(|l| l.current.as_path()),
        );
        if let Some(layout) = layout {
            let kind = if layout.current == layout.main {
                ""
            } else {
                "wt: "
            };
            let branch = super::feed::clean(&layout.branch_label());
            self.project.push_str(&format!(" · {kind}{branch}"));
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
        let target = term.image_target();
        let home = a.settings.home.clone();
        let (mut feed, archive, catalog) = self
            .wait(keys, term, async move {
                tokio::task::spawn_blocking(move || -> Result<_> {
                    let mut feed = Feed::default();
                    feed.configure_images(target, &cwd, trusted);
                    feed.banner(model, &cwd.display().to_string(), trusted);
                    let archive = if resume {
                        super::history::replay(&mut feed, &dir, &stop)?
                    } else {
                        Default::default()
                    };
                    let catalog = freehands::shell::ToolMode::catalog(&home, |_| {})
                        .unwrap_or_else(|_| (freehands::shell::ToolMode::installed(&home), vec![]));
                    Ok((feed, archive, catalog))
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
            if let Some(parent) = &m.forked_from {
                feed.line(format!(
                    "Forked from {:.8} → {:.8} · started in the same workspace",
                    crate::sessions::single(parent),
                    m.id
                ));
            }
            feed.resumed(
                super::ModelLabel::new(&m.model, &m.effort),
                m.calls,
                m.context.saturating_mul(100) / a.context_window(),
            )
        }
        if let Some(warning) = a.peering_warning() {
            feed.line(warning);
        }
        self.attach_peers(a);
        self.providers_pinned = a.settings.auto_providers_override.is_some();
        self.pending_auto = None;
        self.drafts = Default::default();
        self.drafts.archive = archive;
        // Give each session its own return path. Grid work can finish after
        // Esc or a desktop tab switch; never report into a replacement chat.
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        self.table_reports = Some(rx);
        self.drafts.reports = Some(tx);
        #[cfg(feature = "gui")]
        if let Terminal::Native { panel, .. } = term {
            panel
                .listen_with_drafts(a, Some(std::mem::take(&mut self.drafts)))
                .await;
        }
        feed.set_notebook(self.feed.notebook());
        self.notebook = Default::default();
        self.feed = feed;
        self.trusted = trusted;
        self.recovery = None;
        self.connection = Default::default();
        self.prompt.models.clear();
        self.sync_code_mode(a);
        (self.prompt.code_modes, self.prompt.pending_modes) = catalog;
        self.status(a).await
    }
}
