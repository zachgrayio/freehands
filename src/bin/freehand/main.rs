//! Freehand CLI and terminal user interface.

mod dotenv;
mod sessions;
mod ui;
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use freehand::{
    auth::{Auth, BASE, Settings},
    config, mcp,
    session::Mode,
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    subcommand_precedence_over_arg = true,
    about = "Freehand · coding assistant with unsandboxed bash"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Action>,
    #[command(flatten)]
    options: Options,
    #[arg(long, env = "FREEHAND_HOME", global = true)]
    home: Option<PathBuf>,
    #[arg(long,env="OPENAI_BASE_URL",global=true,default_value=BASE)]
    base_url: String,
    #[arg(
        long,
        env = "OPENAI_AUTH_MODE",
        global = true,
        value_enum,
        default_value = "auto"
    )]
    auth: Auth,
}
#[derive(Args)]
struct Options {
    #[arg(
        short = 'c',
        long = "continue",
        conflicts_with = "resume",
        global = true
    )]
    latest: bool,
    /// Browse sessions or resume a unique ID prefix.
    #[arg(long, global = true, value_name = "ID")]
    resume: Option<Option<String>>,
    #[arg(
        long,
        env = "FREEHAND_MEMORY",
        value_enum,
        default_value = "self",
        global = true
    )]
    memory: Mode,
    /// Reuse the latest OpenAI WebSocket response in SELF mode (experimental).
    #[arg(long, env = "FREEHAND_SELF_CONTINUATION", global = true)]
    self_continuation: bool,
    #[arg(long, env = "OPENAI_MODEL", global = true)]
    model: Option<String>,
    #[arg(long, env = "OPENAI_REASONING_EFFORT", global = true)]
    effort: Option<String>,
    #[arg(long, env = "OPENAI_CONTEXT_WINDOW", global = true)]
    context_window: Option<u64>,
}
#[derive(Subcommand)]
enum Action {
    /// Start the interactive terminal (default).
    Tui,
    /// Serve Agent Client Protocol v1 over stdio (unsandboxed).
    Acp,
    /// Sign in with ChatGPT using the browser or revoke a saved login.
    Login {
        #[arg(long)]
        logout: bool,
    },
    /// Check credentials and list the number of available models.
    Doctor,
    /// List, export or delete local sessions.
    Sessions(sessions::Args),
    /// Manage user-level MCP servers and call tools.
    Mcp {
        #[command(subcommand)]
        command: mcp::Command,
    },
}

fn main() -> Result<()> {
    freehand::run(start())
}

async fn start() -> Result<()> {
    let cli = Cli::parse();
    let mut o = cli.options;
    let home = match cli.home {
        Some(path) => std::path::absolute(path)?,
        None => std::env::home_dir()
            .context("No home directory")?
            .join(".freehand"),
    };
    let cwd = std::env::current_dir()?;
    if let Some(Action::Sessions(args)) = cli.command {
        return sessions::run(&home, &cwd, args);
    }
    let vars = dotenv::Dotenv::load(&home, &cwd)?;
    let s = Settings::new(
        home,
        cli.base_url,
        cli.auth,
        std::env::var("OPENAI_API_KEY")
            .ok()
            .or_else(|| vars.get("OPENAI_API_KEY")),
    )?;
    match cli.command.unwrap_or(Action::Tui) {
        Action::Login { logout } => s.login(logout).await,
        Action::Sessions(_) => unreachable!(),
        Action::Doctor => {
            let models = s.models(o.memory).await?;
            println!(
                "{} models · {} · {}",
                models.len(),
                if s.plan(o.memory)? {
                    "ChatGPT · HTTP/2"
                } else {
                    "API key · WebSocket"
                },
                s.base
            );
            Ok(())
        }
        Action::Mcp { command } => mcp::run(&s.home, command).await,
        action @ (Action::Tui | Action::Acp) => {
            let mut s = s;
            let supervisor = s.clone();
            let cfg = config(&s.home)?;
            let model = o
                .model
                .take()
                .or_else(|| vars.get("OPENAI_MODEL"))
                .unwrap_or_else(|| {
                    cfg["openai_model"]
                        .as_str()
                        .unwrap_or("gpt-6.3-astra")
                        .into()
                });
            let effort = o
                .effort
                .take()
                .or_else(|| vars.get("OPENAI_REASONING_EFFORT"))
                .unwrap_or_else(|| cfg["reasoning_effort"].as_str().unwrap_or("medium").into());
            s.max_turns = None;
            s.context_window = o
                .context_window
                .or_else(|| {
                    vars.get("OPENAI_CONTEXT_WINDOW")
                        .and_then(|v| v.parse().ok())
                })
                .map(|v| v.max(1));
            s.self_continuation = o.self_continuation;
            if matches!(action, Action::Acp) {
                anyhow::ensure!(
                    !o.latest && o.resume.is_none(),
                    "Use session/load to resume over ACP"
                );
                let result = freehand::acp::serve(s, o.memory, model, effort).await;
                supervisor.finish_rotations().await;
                return result;
            }
            let result = ui::start(s, cwd, o, model, effort).await;
            supervisor.finish_rotations().await;
            result
        }
    }
}
