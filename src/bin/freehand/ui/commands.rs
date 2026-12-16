//! Expand custom prompts or dispatch terminal commands without starting a turn.
use super::{Terminal, Theme, Ui, prompt::Slash};
use anyhow::{Result, bail, ensure};
use clap::ValueEnum;
use crossterm::event::EventStream;
use freehand::{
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
            Slash::Diff => {
                self.show_diff(&m.cwd, arg, keys, term).await?;
            }
            Slash::Model | Slash::Effort | Slash::Mode | Slash::Resume if arg.is_empty() => {
                self.choose(a, cmd, name, keys, term).await?;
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
        cwd: &std::path::Path,
        arg: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let text = if arg == "git" {
            self.wait(keys, term, workspace::git_diff(cwd)).await?
        } else if arg != "all"
            && let Some(last) = &self.last
        {
            self.feed.diff("Last turn", last.clone(), true);
            return Ok(());
        } else if let Some(base) = self.baseline.clone() {
            let dir = cwd.to_owned();
            let stop = tokio_util::sync::CancellationToken::new();
            let _guard = stop.clone().drop_guard();
            self.wait(keys, term, async move {
                Ok(tokio::task::spawn_blocking(move || {
                    workspace::compare(&base, &workspace::rescan(&dir, &stop, Some(&base)), &stop)
                        .text
                })
                .await?)
            })
            .await?
        } else {
            self.feed
                .line("Nothing to compare yet. Send a message first.");
            return Ok(());
        };
        if text.is_empty() {
            self.feed.line("No changes")
        } else {
            self.feed
                .diff("Changes", super::feed::plain_patch(text).into(), true)
        }

        Ok(())
    }

    async fn choose(
        &mut self,
        a: &Agent,
        cmd: Slash,
        name: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let m = &a.session.meta;

        if matches!(cmd, Slash::Resume) {
            let (home, cwd) = (a.settings.home.clone(), m.cwd.clone());
            self.prompt.sessions = self
                .wait(keys, term, async move {
                    tokio::task::spawn_blocking(move || freehand::session::list(&home, &cwd))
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

        Ok(())
    }

    async fn switch_session(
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
                tokio::task::spawn_blocking(move || Context::discover(&home, &cwd, trusted)).await?
            })
            .await?;
        let agent = Agent::new(a.settings.clone(), next, context.block);
        self.open(&agent, resume, trusted, keys, term).await?;
        self.prompt.commands = context.commands;
        *a = agent;

        Ok(())
    }
}
