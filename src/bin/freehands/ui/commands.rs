//! Expand custom prompts or dispatch terminal commands without starting a turn.
mod worktree;
use super::{EventStream, host::Tab};
use super::{Terminal, Theme, Ui, prompt::Slash};
use anyhow::{Result, bail, ensure};
use clap::ValueEnum;
use freehands::{
    agent::Agent,
    mcp,
    session::{LogEvent, Mode, Session},
    workspace::{self, Context},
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

    pub(super) async fn command(
        &mut self,
        a: &mut Agent,
        s: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<bool> {
        if s != "/copy" {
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
            Slash::Ocaml => return self.browse(Tab::Notebook, a, keys, term).await,
            Slash::Edits => return self.browse(Tab::Edits, a, keys, term).await,
            Slash::Trace => return self.browse(Tab::Trace, a, keys, term).await,
            Slash::Processes => return self.browse(Tab::Processes, a, keys, term).await,
            Slash::Peers => self.feed.line(a.peers(arg).await?),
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
                    freehands::configure(&home, |v| v["theme"] = json!(theme.name()))
                })
                .await??;
                self.theme = theme;
                #[cfg(feature = "gui")]
                term.set_theme(theme);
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
                a.session.rename(arg)?;
                #[cfg(feature = "gui")]
                term.listen(a);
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
            Slash::Resume if arg.is_empty() => {
                if let Some(id) =
                    super::browser::pick(home, &m.cwd, Some(&m.id), self.theme, keys, term).await?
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

    pub(super) async fn switch_session(
        &mut self,
        a: &mut Agent,
        cmd: Slash,
        arg: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let home = &a.settings.home;
        let m = &a.session.meta;
        let cwd = &m.cwd;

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
                tokio::task::spawn_blocking(move || match prefix {
                    Some(id) => crate::sessions::resume(&root, &id),
                    None => Session::open(&root, &dir, mode, model, effort, None),
                })
                .await?
            })
            .await?;
        if resume {
            self.wait(keys, term, a.settings.token(next.meta.mode, None))
                .await?;
        }
        let (trusted, context) = if resume {
            let Some(project) = super::startup::project(
                home,
                &next.meta.cwd,
                a.settings.tool,
                self.theme,
                keys,
                term,
            )
            .await?
            else {
                return Ok(());
            };
            project
        } else {
            let trusted = if matches!(cmd, Slash::Trust) {
                ensure!(matches!(arg, "on" | "off"), "Use /trust on|off");
                arg == "on"
            } else {
                self.trusted
            };
            let (home, cwd) = (home.clone(), cwd.clone());
            let tool = a.settings.tool;
            let context = self
                .wait(keys, term, async move {
                    tokio::task::spawn_blocking(move || {
                        Context::discover_for(&home, &cwd, trusted, tool)
                    })
                    .await?
                })
                .await?;
            (trusted, context)
        };
        self.activate_session(a, next, resume, (trusted, context), keys, term)
            .await
    }

    async fn activate_session(
        &mut self,
        a: &mut Agent,
        next: Session,
        resume: bool,
        (trusted, context): (bool, Context),
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let mut agent = Agent::new(a.settings.clone(), next, context.block);
        #[cfg(feature = "gui")]
        if matches!(term, Terminal::Native { .. }) && !resume {
            agent.session.save().await?;
        }
        agent.join_workspace().await?;
        self.open(&agent, resume, trusted, keys, term).await?;
        self.prompt.commands = context.commands;
        if agent.session.meta.cwd != a.session.meta.cwd {
            self.prompt.set("");
            self.feed.line(format!(
                "Working folder: {}",
                agent.session.meta.cwd.display()
            ));
        }
        *a = agent;

        Ok(())
    }
}
