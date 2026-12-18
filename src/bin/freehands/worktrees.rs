//! Lifecycle management does not require a model, credentials, or the TUI.
use anyhow::Result;
use freehands::workspace::worktree;
use std::path::Path;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
}
#[derive(clap::Subcommand)]
enum Action {
    /// Show branch, path, dirty state and open sessions.
    List,
    /// Create a managed checkout.
    Add { branch: String },
    /// Merge a clean linked branch into the main checkout.
    Merge { target: Option<String> },
    /// Remove an inactive, clean checkout.
    Rm {
        target: String,
        #[arg(short = 'd', long)]
        delete_branch: bool,
    },
    /// Merge, remove and optionally delete the merged branch.
    Finish {
        target: String,
        #[arg(short = 'd', long)]
        delete_branch: bool,
    },
}
pub async fn run(home: &Path, cwd: &Path, args: Args, base: Option<&str>) -> Result<()> {
    anyhow::ensure!(
        base.is_none() || matches!(args.action, Some(Action::Add { .. })),
        "Use --base only with worktree add"
    );
    let report = match args.action.unwrap_or(Action::List) {
        Action::List => worktree::list(home, cwd)?,
        Action::Add { branch } => worktree::add(home, cwd, Some(&branch), base)
            .await?
            .display()
            .to_string(),
        Action::Merge { target } => {
            worktree::manage(home, cwd, target.as_deref(), true, false, false).await?
        }
        Action::Rm {
            target,
            delete_branch,
        } => worktree::manage(home, cwd, Some(&target), false, true, delete_branch).await?,
        Action::Finish {
            target,
            delete_branch,
        } => worktree::manage(home, cwd, Some(&target), true, true, delete_branch).await?,
    };
    println!("{report}");
    Ok(())
}
