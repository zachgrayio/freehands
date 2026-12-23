//! Worktree mutations must run to completion, never in cancellable `Ui::wait`.
mod menu;
use super::{Agent, EventStream, Result, Session, Terminal, Ui, workspace};
use anyhow::{Context, bail, ensure};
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
enum Action {
    Move(Option<String>, Option<String>, Policy),
    Fresh(String, Option<String>),
    List,
    Merge(Option<String>),
    Remove(Option<String>, bool),
    Finish(bool),
}
impl Action {
    fn parse(arg: &str) -> Result<Self> {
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
        Ok(match action {
            Some("list") => Self::List,
            Some("merge") => Self::Merge(opts.target),
            Some("rm") => Self::Remove(opts.target, delete),
            Some("finish") => Self::Finish(delete),
            _ => Self::Move(opts.action, opts.base, policy),
        })
    }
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
        let home = a.settings.home.clone();
        let cwd = a.session.meta.cwd.clone();
        let action = if arg.is_empty() {
            let Some(choice) = menu::pick(self, &cwd, keys, term).await? else {
                return Ok(());
            };
            choice
        } else {
            Action::parse(arg)?
        };
        let result = match action {
            Action::List => worktree::list(&home, &cwd),
            Action::Merge(target) => {
                worktree::manage(&home, &cwd, target.as_deref(), true, false, false).await
            }
            Action::Remove(target, delete) => {
                worktree::manage(&home, &cwd, target.as_deref(), false, true, delete).await
            }
            Action::Finish(delete) => a.finish_worktree(delete).await,
            Action::Fresh(branch, base) => {
                let dest = worktree::add(&home, &cwd, Some(&branch), base.as_deref()).await?;
                // Do not move the original session's metadata or Undo history.
                let open = async {
                    let m = &a.session.meta;
                    let mut next = Session::open(
                        &home,
                        &dest,
                        m.mode,
                        m.model.clone(),
                        m.effort.clone(),
                        None,
                    )?;
                    let selection = self
                        .wait(keys, term, self.code_options.resolve(&home, None))
                        .await?;
                    if self.code_options.tool.is_none() {
                        next.meta.code_mode = Some(selection.0);
                    }
                    next.save().await?;
                    let trusted = workspace::trust(&home, &dest)?.unwrap_or(false);
                    let context =
                        workspace::Context::discover_for(&home, &dest, trusted, selection.0)?;
                    self.activate_session(a, next, false, (trusted, context, selection), keys, term)
                        .await
                };
                return open.await.with_context(|| {
                    format!(
                        "Created {} but could not open the new session",
                        dest.display()
                    )
                });
            }
            Action::Move(branch, base, policy) => {
                let (branch, base) = (branch.as_deref(), base.as_deref());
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
            self.attach_peers(a);
            #[cfg(feature = "gui")]
            term.listen(a).await;
            self.recovery = None;
            self.prompt.set("");
            self.prompt.commands.clear();
            self.show_workspace(dest);
            self.feed.relocate(dest);
            self.trusted = false;
            self.feed.image_workspace(dest, false);
            a.context.clear();
            self.trusted = workspace::trust(&home, dest)?.unwrap_or(false);
            self.feed.image_workspace(dest, self.trusted);
            let context =
                workspace::Context::discover_for(&home, dest, self.trusted, a.settings.tool)?;
            self.prompt.commands = context.commands;
            a.context = context.block;
        }
        self.feed.line(result?);
        Ok(())
    }
}
