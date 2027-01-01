//! Expand custom prompts or dispatch terminal commands without starting a turn.
mod inspector;
mod session;
mod worktree;
use super::{EventStream, host::Tab};
use super::{Terminal, Theme, Ui, prompt::Slash};
use anyhow::{Result, bail, ensure};
use clap::ValueEnum;
use freehands::{
    agent::Agent,
    mcp,
    session::{LogEvent, Mode, Session},
    workspace,
};
use serde_json::json;

impl Ui {
    pub(super) fn expand(&self, s: String) -> Result<String, String> {
        let Some(raw) = s.strip_prefix('/') else {
            return Ok(s);
        };
        let (name, args) = raw.split_once(' ').unwrap_or((raw, ""));
        if Slash::from_str(name, false).is_ok() {
            return Err(s);
        }
        self.prompt
            .commands
            .get(name)
            .map(|t| t.replace("$ARGUMENTS", args))
            .ok_or(s)
    }

    async fn ensure_installed(
        &mut self,
        home: &std::path::Path,
        mode: freehands::shell::ToolMode,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<bool> {
        if mode.is_auto() || mode.registered() {
            return Ok(true);
        }
        // Autocomplete is a snapshot. A user drop-in may have appeared or
        // replaced a shipped definition since this session opened.
        let root = home.to_owned();
        (self.prompt.code_modes, self.prompt.pending_modes) = self
            .wait(keys, term, async move {
                tokio::task::spawn_blocking(move || {
                    freehands::shell::ToolMode::catalog(&root, |_| {})
                })
                .await?
            })
            .await?;
        let Some(provider) = self.prompt.pending_provider(mode.name()).cloned() else {
            // Let normal registration report unknown or invalid providers.
            return Ok(true);
        };
        let mut dialog = crate::ui::install::Dialog::new(home, provider);
        loop {
            term.draw(|f| dialog.draw(f.buffer_mut(), self.theme.palette()))?;
            tokio::select! {
                result = dialog.changed() => {
                    if let Some(mode) = result {
                        self.feed.line(format!("Installed {}", mode.name()));
                        return Ok(true);
                    }
                }
                event = super::next_event(keys) => {
                    let Some(event) = event else {
                        self.quitting = true;
                        return Ok(false);
                    };
                    if dialog.dismissed(event?) {
                        return Ok(false);
                    }
                }
            }
        }
    }

    pub(super) async fn command(
        &mut self,
        a: &mut Agent,
        s: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<bool> {
        if !matches!(s, "/copy" | "/notebook") {
            self.feed.command(s);
        }
        let raw = s.trim_start_matches('/');
        let (name, arg) = raw.split_once(' ').unwrap_or((raw, ""));
        let arg = arg.trim();
        let Ok(cmd) = Slash::from_str(name, false) else {
            bail!("Unknown command /{name}")
        };
        a.session
            .log_event(LogEvent::SlashCommand {
                name: name.into(),
                args: arg.into(),
            })
            .await?;
        let home = &a.settings.home;
        let m = &a.session.meta;
        match cmd {
            Slash::Quit => return Ok(true),
            Slash::Copy => self.start_copy(),
            Slash::Worktree => self.worktree(a, arg, keys, term).await?,
            Slash::Peers if arg.is_empty() => return self.browse(Tab::Outbox, a, keys, term).await,
            Slash::Peers if arg == "list" => self.feed.line(a.peers("").await?),
            Slash::Outbox => return self.browse(Tab::Outbox, a, keys, term).await,
            Slash::Notebook if arg.is_empty() => self.toggle_notebook(),
            Slash::Notebook | Slash::Code if arg.starts_with("view ") => {
                let mode = arg[5..].trim().parse().map_err(anyhow::Error::msg)?;
                a.select_notebook(mode)?;
                self.drafts.selected = Some(mode);
                return self.browse(Tab::Notebook, a, keys, term).await;
            }
            Slash::Code if arg.is_empty() => {
                return self.browse(Tab::Notebook, a, keys, term).await;
            }
            Slash::Notebook | Slash::Code => {
                let mode = arg
                    .parse::<freehands::shell::ToolMode>()
                    .map_err(anyhow::Error::msg)?;
                if mode.is_auto() && mode == a.settings.tool {
                    if self.providers_pinned {
                        self.feed
                            .line("Auto providers are pinned by the launch override");
                        return Ok(false);
                    }
                    let prepared = self.wait(keys, term, a.prepare_code_mode(mode)).await?;
                    self.pending_auto = Some(prepared);
                    self.apply_auto(a, term).await;
                    return Ok(false);
                }
                if mode == a.settings.tool {
                    self.feed.line(format!("Already using {}", mode.label()));
                    return Ok(false);
                }
                if !self.ensure_installed(home, mode, keys, term).await? {
                    return Ok(self.quitting);
                }
                let options = crate::preferences::CodeOptions {
                    tool: Some(mode),
                    ..self.code_options
                };
                let (home, cwd, trusted) = (home.clone(), m.cwd.clone(), self.trusted);
                let (prepared, reads, context) = self
                    .wait(keys, term, async {
                        let (_, reads) = options.resolve(&home, None).await?;
                        let prepared = a.prepare_code_mode(mode).await?;
                        let context = tokio::task::spawn_blocking(move || {
                            workspace::Context::discover_for(&home, &cwd, trusted, mode)
                        })
                        .await??;
                        Ok((prepared, reads, context))
                    })
                    .await?;
                a.switch_code_mode(prepared, reads, context.block).await?;
                self.drafts.reset_views();
                self.sync_code_mode(a);
                #[cfg(feature = "gui")]
                term.listen(a).await;
                self.feed.line(format!(
                    "Code mode · {} · live bindings reset",
                    mode.label()
                ));
            }
            Slash::Edits => return self.browse(Tab::Edits, a, keys, term).await,
            Slash::Audit => return self.browse(Tab::Audit, a, keys, term).await,
            Slash::Trace => return self.browse(Tab::Trace, a, keys, term).await,
            Slash::Processes => return self.browse(Tab::Processes, a, keys, term).await,
            Slash::Peers => self.feed.line(a.peers(arg).await?),
            Slash::Help => self.feed.help(),
            Slash::Settings => self.open_settings(home, term).await,
            Slash::Theme => {
                if arg.is_empty() {
                    self.prompt.set("/theme ");
                    self.prompt.suggest();
                    return Ok(false);
                }
                let theme = Theme::from_str(arg, true).map_err(anyhow::Error::msg)?;
                let home = home.clone();
                tokio::task::spawn_blocking(move || {
                    freehands::configure(&home, |v| v["theme"] = json!(theme.name()))
                })
                .await??;
                self.theme = theme;
                #[cfg(feature = "gui")]
                term.set_theme(theme).await;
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
            Slash::Context if arg != "path" => {
                return self.browse(Tab::Context, a, keys, term).await;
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
                    .map(String::as_str)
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
            Slash::Undo => self.undo_turn(a, keys, term).await?,
            Slash::Diff => {
                self.show_diff(&a.session, arg, keys, term).await?;
            }
            Slash::Model | Slash::Effort | Slash::Mode if arg.is_empty() => {
                self.prompt.set(&format!("/{name} "));
                self.prompt.suggest();
                if self.prompt.menu.is_empty() {
                    self.feed.line("No choices available")
                }
            }
            Slash::Rename => {
                a.session.rename_async(arg.to_owned()).await?;
                #[cfg(feature = "gui")]
                term.listen(a).await;
                self.feed.line(format!("Renamed: {arg}"));
            }
            Slash::Export => {
                let path = if arg.is_empty() {
                    m.cwd.join(format!("freehands-{}.html", m.id))
                } else if let Some(file) = arg.strip_prefix("~/") {
                    std::env::home_dir()
                        .ok_or_else(|| anyhow::anyhow!("No home directory"))?
                        .join(file)
                } else {
                    m.cwd.join(arg)
                };
                let html = !path.extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown")
                });
                let (home, dir, mut meta) = (home.clone(), a.session.dir.clone(), m.clone());
                let saved = tokio::task::spawn_blocking(move || -> Result<_> {
                    if meta.title.is_empty() && dir.join("session.json").try_exists()? {
                        meta = freehands::session::resolve(&home, &meta.id)?;
                    }
                    crate::sessions::save(&dir, &meta, &path, html)?;
                    Ok(path)
                })
                .await??;
                self.feed.line(format!("Saved {}", saved.display()));
            }
            Slash::Fork => {
                ensure!(arg.is_empty(), "Use /fork without arguments");
                let id = m.id.clone();
                if !a.session.dir.join("session.json").try_exists()? {
                    a.session.save().await?;
                }
                self.switch_session(a, cmd, &id, keys, term).await?;
            }
            Slash::Resume if arg.is_empty() => {
                if let Some(id) =
                    super::browser::pick(home, &m.cwd, Some(&m.id), false, self.theme, keys, term)
                        .await?
                {
                    self.switch_session(a, cmd, &id, keys, term).await?;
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
                #[cfg(feature = "gui")]
                term.listen(a).await;
                self.feed.line(format!("Set {name} to {arg}"));
            }
            Slash::Trust if arg.is_empty() => self.feed.line(format!(
                "Trusted: {} · /trust on|off starts fresh",
                self.trusted
            )),
            Slash::Trust | Slash::Mode | Slash::Reset | Slash::Resume => {
                self.switch_session(a, cmd, arg, keys, term).await?;
                self.feed.command(s);
            }
        }
        Ok(false)
    }

    async fn show_diff(
        &mut self,
        session: &freehands::session::Session,
        arg: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let cwd = &session.meta.cwd;
        let text = if arg == "git" {
            self.wait(keys, term, workspace::git_diff(cwd)).await?
        } else {
            let snapshots = freehands::session::undo::Snapshots::new(session)?;
            let (all, path) = match arg {
                "all" => (true, ""),
                s if s.starts_with("all ") => (true, s[4..].trim()),
                path => (false, path),
            };
            self.wait(keys, term, snapshots.changes(all, path)).await?
        };
        if text.is_empty() {
            self.feed.line("No changes")
        } else {
            self.feed
                .diff("Changes", super::feed::plain_patch(text.into()), true)
        }

        Ok(())
    }
}
