//! Manage the trusted user registry. No provider credentials or session required.
use anyhow::Result;
use freehands::shell::ToolMode;
use std::path::{Path, PathBuf};

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// List built-in modes and installed plugin manifests without running them.
    List,
    /// Register a trusted plugin.toml; does not copy or execute programs.
    Add { name: ToolMode, directory: PathBuf },
    /// Remove an added registration, not the original files.
    Remove { name: ToolMode },
    /// Launch a trusted worker and verify the handshake in a temporary directory.
    Check { name: ToolMode },
}
impl Command {
    pub async fn run(self, home: &Path) -> Result<()> {
        match self {
            Self::List => {
                for mode in ToolMode::list(home, |e| eprintln!("Warning: {e:#}"))? {
                    println!("{}", mode.name());
                }
            }
            Self::Add { name, directory } => name.install(home, &directory)?,
            Self::Remove { name } => name.uninstall(home)?,
            Self::Check { name } => {
                name.register(home).await?;
                freehands::shell::check_worker(name).await?;
                println!("{}: {:?}", name.name(), name.capabilities());
            }
        }
        Ok(())
    }
}
