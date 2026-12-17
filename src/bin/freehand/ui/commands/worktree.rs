//! Worktree mutations must run to completion, never in cancellable `Ui::wait`.
use super::{Agent, EventStream, Result, Terminal, Ui, workspace};
use anyhow::{bail, ensure};
use clap::Parser;
use crossterm::event::{Event, KeyCode, KeyEventKind};
use workspace::worktree::{self, Policy};

#[derive(Parser)]
#[command(name="/worktree",group=clap::ArgGroup::new("policy").args(["move_all","keep_main","clean"]))]
struct Options {
    action: Option<String>,
    target: Option<String>,
    #[arg(long)]
    base: Option<String>,
    #[arg(long)]
    move_all: bool,
    #[arg(long)]
    keep_main: bool,
    #[arg(long)]
    clean: bool,
    #[arg(long, short = 'd')]
    delete_branch: bool,
}
impl Ui {
    async fn ask_wip(&mut self, keys: &mut EventStream, term: &mut Terminal) -> Result<Policy> {
        self.feed.line("Pre-session changes: [1] Move all WIP  [2] Copy and keep main  [3] Start clean at HEAD  [Esc] Cancel");
        loop {
            self.draw(term, None)?;
            let Some(event) = super::super::next_event(keys).await else {
                bail!("Cancelled")
            };
            if let Event::Key(k) = event?
                && k.kind == KeyEventKind::Press
            {
                match k.code {
                    KeyCode::Char('1') => return Ok(Policy::MoveAll),
                    KeyCode::Char('2') => return Ok(Policy::Keep),
                    KeyCode::Char('3') => return Ok(Policy::Clean),
                    KeyCode::Esc => bail!("Cancelled"),
                    _ => (),
                }
            }
        }
    }
    pub(super) async fn worktree(
        &mut self,
        a: &mut Agent,
        arg: &str,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let opts = Options::try_parse_from(
            std::iter::once("/worktree".into()).chain(shell_words::split(arg)?),
        )?;
        let policy = if opts.move_all {
            Policy::MoveAll
        } else if opts.keep_main {
            Policy::Keep
        } else if opts.clean {
            Policy::Clean
        } else {
            Policy::Auto
        };
        let home = a.settings.home.clone();
        let cwd = a.session.meta.cwd.clone();
        let action = opts.action.as_deref();
        let target = opts.target.as_deref();
        let delete = opts.delete_branch;
        ensure!(
            !delete || matches!(action, Some("rm" | "finish")),
            "Use --delete-branch only with rm or finish"
        );
        ensure!(
            target.is_none() || matches!(action, Some("merge" | "rm")),
            "Unexpected worktree argument"
        );
        ensure!(
            !matches!(action, Some("list" | "merge" | "rm" | "finish"))
                || (opts.base.is_none() && policy == Policy::Auto),
            "Use transfer flags only with a new branch"
        );
        let result = match action {
            Some("list") => worktree::list(&home, &cwd),
            Some("merge") => worktree::manage(&home, &cwd, target, true, false, false).await,
            Some("rm") => worktree::manage(&home, &cwd, target, false, true, delete).await,
            Some("finish") => a.finish_worktree(delete).await,
            branch => {
                let base = opts.base.as_deref();
                match a.move_worktree(branch, base, policy, self.trusted).await {
                    Err(e)
                        if policy == Policy::Auto
                            && e.to_string().starts_with("Pre-session changes.") =>
                    {
                        let decision = self.ask_wip(keys, term).await?;
                        a.move_worktree(branch, base, decision, self.trusted).await
                    }
                    r => r,
                }
            }
        };
        if cwd != a.session.meta.cwd {
            let dest = &a.session.meta.cwd;
            self.drawer.attach(a.peer_view());
            self.recovery = None;
            self.prompt.set("");
            self.prompt.commands.clear();
            self.show_workspace(dest);
            self.trusted = false;
            a.context.clear();
            self.trusted = workspace::trust(&home, dest)?.unwrap_or(false);
            let context = workspace::Context::discover(&home, dest, self.trusted)?;
            self.prompt.commands = context.commands;
            a.context = context.block;
        }
        self.feed.line(result?);
        Ok(())
    }
}
