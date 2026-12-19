//! Prepare a replacement session before switching the chat to it.
use super::{Agent, EventStream, Mode, Result, Session, Slash, Terminal, Ui};
use crate::ui::chat::startup;
use anyhow::ensure;
use clap::ValueEnum;
use freehands::workspace::Context;
impl Ui {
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
            let Some(project) = startup::project(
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

    pub(super) async fn activate_session(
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
