//! Manage the trusted user registry. No provider credentials or session required.
use anyhow::{Context, Result, ensure};
use freehands::shell::ToolMode;
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// List installed and pending providers without running them.
    List,
    /// Register a trusted directory. Read the name and runtime from its manifests.
    Add {
        /// Provider directory, or the expected name if DIRECTORY follows.
        #[arg(value_name = "DIRECTORY_OR_NAME")]
        source: PathBuf,
        directory: Option<PathBuf>,
        /// Require mise and approve locked installation and worker verification.
        #[arg(long)]
        mise: bool,
        /// Approve runtime installation and worker verification without prompting.
        #[arg(short, long)]
        yes: bool,
    },
    /// Install a pending user or optional distribution provider by name.
    Install {
        name: ToolMode,
        /// Approve runtime installation and worker verification without prompting.
        #[arg(short, long)]
        yes: bool,
    },
    /// Remove an added registration, not the original files.
    Remove { name: ToolMode },
    /// Launch a trusted worker and verify the handshake in a temporary directory.
    Check { name: ToolMode },
}
impl Command {
    pub async fn run(self, home: &Path) -> Result<()> {
        match self {
            Self::List => {
                let (installed, pending) =
                    ToolMode::catalog(home, |e| eprintln!("Warning: {e:#}"))?;
                for mode in installed {
                    println!("{}", mode.name());
                }
                for provider in pending {
                    let mode = provider.mode;
                    println!(
                        "{} (pending: code_mode install {})",
                        mode.name(),
                        mode.name()
                    );
                }
            }
            Self::Add {
                source,
                directory,
                mise,
                yes,
            } => {
                let (expected, dir) = if let Some(dir) = directory {
                    let name = source
                        .to_str()
                        .context("Non-UTF8 provider name")?
                        .parse::<ToolMode>()
                        .map_err(anyhow::Error::msg)?;
                    (Some(name), dir)
                } else {
                    (None, source)
                };
                let (name, needs_mise) = ToolMode::from_directory(&dir)?;
                if let Some(id) = expected {
                    ensure!(id == name, "Wrong plugin name for {}", id.name());
                }
                if mise || needs_mise {
                    install(home, name, &dir, mise || yes).await?;
                } else {
                    name.install(home, &dir)?;
                }
            }
            Self::Install { name, yes } => {
                let (installed, pending) =
                    ToolMode::catalog(home, |e| eprintln!("Warning: {e:#}"))?;
                ensure!(
                    !installed.contains(&name),
                    "{} is already installed",
                    name.name()
                );
                let provider = pending.iter().find(|p| p.mode == name).with_context(|| format!("No pending provider named {}. Run code_mode list to see available providers.", name.name()))?;
                install(home, name, &provider.directory, yes).await?;
            }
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

async fn install(home: &Path, mode: ToolMode, dir: &Path, approved: bool) -> Result<()> {
    if !approved {
        let source = crate::sessions::single(&dir.to_string_lossy());
        eprintln!(
            "{} ({source}): mise will download locked tools and run the worker as your user.",
            mode.name()
        );
        ensure!(
            io::stdin().is_terminal() && io::stderr().is_terminal(),
            "Installation requires confirmation. Review the provider, then pass --yes to approve."
        );
        eprint!("Trust and install this provider? [y/N] ");
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        ensure!(answer.trim().eq_ignore_ascii_case("y"), "Not installed");
    }
    eprintln!(
        "{}: installing locked tools and checking worker…",
        mode.name()
    );
    mode.install_with_mise(home, dir).await?;
    println!("{}: installed and verified", mode.name());
    Ok(())
}
