#![warn(missing_docs, clippy::exhaustive_enums, clippy::exhaustive_structs)]
//! Freehands CLI and terminal user interface.

mod code_mode;
mod dotenv;
mod exec;
mod legacy;
mod preferences;
mod sessions;
#[cfg(unix)]
#[path = "notebook/supervisor.rs"]
mod supervisor;
mod ui;
mod worktrees;
use anyhow::{Context, Result};
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, parser::ValueSource};
use freehands::{
    auth::{Auth, BASE, Settings},
    config, mcp,
    session::Mode,
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "freehands",
    bin_name = "freehands",
    version,
    subcommand_precedence_over_arg = true,
    after_help = "Embedded tools (no agent startup):\n  freehands rg [ARGS]...    Run ripgrep; see 'freehands rg --help'",
    about = "Freehands · coding assistant with unsandboxed code modes"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Action>,
    #[command(flatten)]
    options: Options,
    #[arg(long, env = "FREEHANDS_HOME", global = true)]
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
#[derive(Args, Clone)]
struct Options {
    /// Open the native workspace instead of the terminal.
    #[arg(long, global = true)]
    gui: bool,
    /// Show inline notebook cells in Chat (default). Use --notebook=false for classic Chat.
    #[arg(long, global = true, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    notebook: Option<bool>,
    /// Launch in a new managed Git worktree.
    #[arg(long,global=true, conflicts_with_all=["latest","resume"],value_name="BRANCH")]
    worktree: Option<Option<String>>,
    /// Starting Git revision for --worktree.
    #[arg(long, global = true, value_name = "REF")]
    base: Option<String>,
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
    #[arg(skip)]
    fork: bool,
    #[arg(skip)]
    initial_prompt: Option<String>,
    #[arg(
        long,
        env = "FREEHANDS_MEMORY",
        value_enum,
        default_value = "self",
        global = true
    )]
    memory: Mode,
    /// Use WebSockets for ChatGPT steering. Set to false to use HTTP/2.
    #[arg(
        long, env = "FREEHANDS_CHATGPT_WEBSOCKET", global = true,
        action = clap::ArgAction::Set, default_value_t = true,
        num_args = 0..=1, require_equals = true, default_missing_value = "true"
    )]
    chatgpt_websocket: bool,
    /// Reuse SELF responses on a live WebSocket. Explicitly opt in for custom providers.
    #[arg(
        long, env = "FREEHANDS_SELF_CONTINUATION", global = true,
        action = clap::ArgAction::Set,
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1, require_equals = true, default_missing_value = "true"
    )]
    self_continuation: Option<bool>,
    /// Choose a code mode (see code_mode list). Default: auto, per-call selection.
    #[arg(
        long = "tool",
        env = "FREEHANDS_TOOL",
        global = true,
        value_name = "TOOL"
    )]
    agent_tool: Option<freehands::shell::ToolMode>,
    /// Use Auto with only these trusted providers, in tab order. Overrides config.json for this run.
    #[arg(
        long,
        env = "FREEHANDS_AUTO_PROVIDERS",
        global = true,
        value_name = "ID,ID,..."
    )]
    auto_providers: Option<String>,
    /// Run up to N independent reads at once (default: inspect-capable providers 4, otherwise 1; bare flag: 4).
    #[arg(long, env = "FREEHANDS_PARALLEL_READS", global = true, value_name = "N", num_args = 0..=1, default_missing_value = "4")]
    parallel_reads: Option<std::num::NonZeroUsize>,
    /// Allow explicit peer requests for up to 8 KiB of recent conversation.
    #[arg(long, env = "FREEHANDS_PEER_SHARE", global = true)]
    peer_share: bool,
    /// Advertise the optional editing field in workspace sessions.
    #[arg(long, env = "FREEHANDS_ADVERTISE_EDITING", global = true, action = clap::ArgAction::Set)]
    advertise_editing: Option<bool>,
    #[arg(long, env = "OPENAI_MODEL", global = true)]
    model: Option<String>,
    #[arg(long, env = "OPENAI_REASONING_EFFORT", global = true)]
    effort: Option<String>,
    #[arg(long, env = "OPENAI_CONTEXT_WINDOW", global = true)]
    context_window: Option<u64>,
}
#[derive(Subcommand)]
enum Action {
    /// Manage trusted executable code modes.
    #[command(name = "code_mode", alias = "code-mode")]
    CodeMode {
        #[command(subcommand)]
        command: code_mode::Command,
    },
    /// Start the interactive terminal (default).
    Tui,
    /// Fork a saved conversation by ID prefix, or choose one interactively.
    Fork {
        id: Option<String>,
        /// Send this prompt in the new session.
        prompt: Option<String>,
    },
    /// Run one unsandboxed task in the current directory and print the final answer.
    Exec(exec::Args),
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
    /// List, add, merge, remove or finish linked Git checkouts.
    Worktree(worktrees::Args),
    /// Inspect and coordinate with live sessions in this workspace.
    Peer {
        #[command(subcommand)]
        command: freehands::peer::Command,
    },
    /// Manage user-level MCP servers and call tools.
    Mcp {
        #[command(subcommand)]
        command: mcp::Command,
    },
}

fn main() -> Result<std::process::ExitCode> {
    // Multicall convention: `freehands <tool> [args...]`. Dispatch on argv[1]
    // before Clap, Tokio or dotenv so each tool owns all subsequent arguments
    // (including --help, --version and non-UTF-8 file names) and its exit code.
    match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|s| s.to_str())
    {
        Some("rg") => {
            // Exported workspaces often have .gitignore but no .git. Keep user
            // flags last so --require-git and --no-ignore can override this.
            let args = std::iter::once(std::ffi::OsString::from("--no-require-git"))
                .chain(std::env::args_os().skip(2));
            return Ok(ripgrep::run(args));
        }
        #[cfg(unix)]
        Some("--internal-worker") => supervisor::worker(false)?,
        #[cfg(unix)]
        Some("--internal-probe") => supervisor::worker(true)?,
        #[cfg(unix)]
        Some("--internal-job") => supervisor::run()?,
        _ => freehands::run(start())?,
    }
    Ok(std::process::ExitCode::SUCCESS)
}

async fn start() -> Result<()> {
    let matches = Cli::command().get_matches();
    let mut cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    if let Some(Action::Fork { id, prompt }) = &mut cli.command {
        let o = &mut cli.options;
        anyhow::ensure!(
            !o.latest && o.resume.is_none() && o.worktree.is_none(),
            "fork cannot be combined with --continue, --resume or --worktree"
        );
        o.resume = Some(id.take());
        o.fork = true;
        o.initial_prompt = prompt.take();
        cli.command = Some(Action::Tui);
    }
    // Include startup diagnostics (such as legacy import warnings) and
    // shutdown work, without redirecting CLI or protocol commands.
    #[cfg(feature = "gui")]
    let _gui_output = cli.options.gui.then(ui::capture::start).transpose()?;
    legacy::on_start(&cli)?;
    let mut o = cli.options;
    anyhow::ensure!(
        o.notebook.is_none() || matches!(cli.command, None | Some(Action::Tui)),
        "--notebook is only available for interactive sessions"
    );
    if o.gui {
        anyhow::ensure!(
            matches!(cli.command, None | Some(Action::Tui)),
            "--gui is only available for interactive sessions"
        );
        anyhow::ensure!(
            cfg!(feature = "gui"),
            "This terminal-only build does not include the native workspace. Rebuild with default features to use --gui."
        );
    }
    let home = match cli.home {
        Some(path) => std::path::absolute(path)?,
        None => std::env::home_dir()
            .context("No home directory")?
            .join(".freehands"),
    };
    let cwd = std::env::current_dir()?;
    anyhow::ensure!(
        o.worktree.is_none() || matches!(cli.command, None | Some(Action::Acp | Action::Tui)),
        "Use --worktree only at TUI or ACP launch"
    );
    if let Some(Action::Worktree(args)) = cli.command {
        return worktrees::run(&home, &cwd, args, o.base.as_deref()).await;
    }
    anyhow::ensure!(
        o.base.is_none() || o.worktree.is_some(),
        "Use --base with --worktree or worktree add"
    );
    if let Some(Action::CodeMode { command }) = cli.command {
        return command.run(&home).await;
    }
    if let Some(Action::Sessions(args)) = cli.command {
        return sessions::run(&home, &cwd, args);
    }
    let vars = dotenv::Dotenv::load(&home, &cwd)?;
    let private_http = matches!(&cli.command, Some(Action::Exec(args)) if args.allow_private_http);
    let mut s = Settings::with_private_http(
        home,
        cli.base_url,
        cli.auth,
        std::env::var("OPENAI_API_KEY").ok().or_else(|| {
            if private_http {
                None
            } else {
                vars.get("OPENAI_API_KEY")
            }
        }),
        private_http,
    )?;
    s.chatgpt_websocket = o.chatgpt_websocket;
    s.self_continuation = o.self_continuation.unwrap_or(true);
    s.custom_continuation = o.self_continuation == Some(true);
    match cli.command.unwrap_or(Action::Tui) {
        Action::Login { logout } => s.login(logout).await,
        Action::Fork { .. }
        | Action::CodeMode { .. }
        | Action::Sessions(_)
        | Action::Worktree(_) => unreachable!(),
        Action::Doctor => {
            let models = s.models(o.memory).await?;
            println!(
                "{} models · {} · {}",
                models.len(),
                if s.plan(o.memory)? {
                    if s.chatgpt_uses_websocket() {
                        "ChatGPT · WebSocket"
                    } else {
                        "ChatGPT · HTTP/2"
                    }
                } else {
                    "API key · WebSocket"
                },
                s.base
            );
            Ok(())
        }
        Action::Peer { command } => {
            println!("{}", freehands::peer::run(&s.home, &cwd, command)?);
            Ok(())
        }
        Action::Mcp { command } => mcp::run(&s.home, command).await,
        action @ (Action::Tui | Action::Acp | Action::Exec(_)) => {
            // Explicit flags outrank the other option's environment default too.
            if matches.value_source("auto_providers") == Some(ValueSource::CommandLine)
                && matches.value_source("agent_tool") == Some(ValueSource::EnvVariable)
            {
                o.agent_tool = None;
            } else if matches.value_source("agent_tool") == Some(ValueSource::CommandLine)
                && o.agent_tool.is_some_and(|m| !m.is_auto())
                && matches.value_source("auto_providers") == Some(ValueSource::EnvVariable)
            {
                o.auto_providers = None;
            }
            if let Some(list) = o.auto_providers.take() {
                anyhow::ensure!(
                    o.agent_tool.is_none_or(|m| m.is_auto()),
                    "--auto-providers requires Auto; remove --tool or use --tool auto"
                );
                s.auto_providers_override = Some(preferences::parse_providers(&list)?);
                o.agent_tool = Some(freehands::shell::ToolMode::auto());
            }
            let supervisor = s.clone();
            let mut cfg = config(&s.home)?;
            // Overrides take precedence even if the overridden file value is invalid.
            for (key, env) in [
                ("model_retries", "FREEHANDS_MODEL_RETRIES"),
                ("model_retry_delay_ms", "FREEHANDS_MODEL_RETRY_DELAY_MS"),
            ] {
                if let Ok(value) = std::env::var(env) {
                    cfg.as_object_mut()
                        .context("Expected a config object")?
                        .insert(
                            key.into(),
                            value
                                .parse::<u64>()
                                .with_context(|| format!("Invalid {env}"))?
                                .into(),
                        );
                }
            }
            let wait = std::env::var("FREEHANDS_PEER_CLAIM_WAIT_MS").ok();
            if let Some(fields) = cfg.as_object_mut() {
                if o.agent_tool.is_some() {
                    fields.remove("tool");
                    if s.auto_providers_override.is_some()
                        || o.agent_tool.is_some_and(|m| !m.is_auto())
                    {
                        fields.remove("auto_providers");
                    }
                }
                if o.parallel_reads.is_some() {
                    fields.remove("parallel_reads");
                }
                if o.advertise_editing.is_some() {
                    fields.remove("advertise_editing");
                }
                if wait.is_some() {
                    fields.remove("peer_claim_wait_ms");
                }
            }
            let cfg: preferences::Launch =
                serde_json::from_value(cfg).context("Invalid launch settings")?;
            cfg.check_retries()?;
            if let Some(limit) = cfg.model_retries {
                s.model_retries = limit;
            }
            if let Some(delay) = cfg.model_retry_delay_ms {
                s.model_retry_delay = std::time::Duration::from_millis(delay);
            }
            // Interactive sessions select after loading their own metadata. The
            // GUI workspace chooser must not start an unused default provider.
            if !matches!(action, Action::Tui) {
                s.tool = o
                    .agent_tool
                    .or(cfg.tool)
                    .unwrap_or_else(freehands::shell::ToolMode::auto);
                if s.tool.is_auto() {
                    s.prepare_auto().await?;
                } else {
                    s.tool.register(&s.home).await?;
                }
                s.max_parallel_reads = preferences::CodeOptions::limit(
                    s.tool,
                    o.parallel_reads.or(cfg.parallel_reads),
                );
            }
            let model = o
                .model
                .take()
                .or_else(|| vars.get("OPENAI_MODEL"))
                .or(cfg.openai_model)
                .unwrap_or_else(|| "gpt-6.3-astra".into());
            let effort = o
                .effort
                .take()
                .or_else(|| vars.get("OPENAI_REASONING_EFFORT"))
                .or(cfg.reasoning_effort)
                .unwrap_or_else(|| "medium".into());
            s.max_turns = None;
            s.context_window = o
                .context_window
                .or_else(|| {
                    vars.get("OPENAI_CONTEXT_WINDOW")
                        .and_then(|v| v.parse().ok())
                })
                .map(|v| v.max(1));
            s.peer_share = o.peer_share;
            s.advertise_editing = o
                .advertise_editing
                .or(cfg.advertise_editing)
                .unwrap_or(true);
            let wait = wait
                .map(|v| v.parse::<u64>())
                .transpose()?
                .or(cfg.peer_claim_wait_ms)
                .unwrap_or(5000);
            preferences::check_wait(wait)?;
            s.peer_wait = std::time::Duration::from_millis(wait);
            let dest = match &o.worktree {
                Some(branch) => Some(
                    freehands::workspace::worktree::add(
                        &s.home,
                        &cwd,
                        branch.as_deref(),
                        o.base.as_deref(),
                    )
                    .await?,
                ),
                None => None,
            };
            if let Action::Exec(args) = action {
                anyhow::ensure!(
                    !o.latest && o.resume.is_none(),
                    "exec starts a fresh session"
                );
                let result = exec::run(args, s, cwd, o.memory, model, effort).await;
                supervisor.finish_rotations().await;
                return result;
            }
            if matches!(action, Action::Acp) {
                anyhow::ensure!(
                    !o.latest && o.resume.is_none(),
                    "Use session/load to resume over ACP"
                );
                let result = freehands::acp::serve_at(s, o.memory, model, effort, dest).await;
                supervisor.finish_rotations().await;
                return result;
            }
            let result = ui::start(s, dest.unwrap_or(cwd), o, model, effort).await;
            supervisor.finish_rotations().await;
            result
        }
    }
}

#[cfg(test)]
mod options_tests {
    use super::*;
    #[test]
    fn notebook_switch_preserves_bare_flag_and_allows_classic_chat() {
        let cli = Cli::try_parse_from(["freehands", "--notebook", "tui"]).expect("bare flag");
        assert_eq!(cli.options.notebook, Some(true));
        let cli = Cli::try_parse_from(["freehands", "--gui", "--notebook=false"]).expect("classic");
        assert_eq!(cli.options.notebook, Some(false));
    }

    #[test]
    fn chatgpt_websocket_default_and_opt_out() {
        let cli = Cli::try_parse_from(["freehands"]).expect("defaults");
        if std::env::var_os("FREEHANDS_CHATGPT_WEBSOCKET").is_none() {
            assert!(cli.options.chatgpt_websocket);
        }
        let cli =
            Cli::try_parse_from(["freehands", "--chatgpt-websocket", "acp"]).expect("bare flag");
        assert!(cli.options.chatgpt_websocket);
        let cli = Cli::try_parse_from(["freehands", "tui", "--chatgpt-websocket=false"])
            .expect("opt out");
        assert!(!cli.options.chatgpt_websocket);
    }

    #[test]
    fn self_continuation_default_and_opt_out() {
        if std::env::var_os("FREEHANDS_SELF_CONTINUATION").is_none() {
            let cli = Cli::try_parse_from(["freehands"]).expect("defaults");
            assert_eq!(cli.options.self_continuation, None);
        }
        let cli =
            Cli::try_parse_from(["freehands", "--self-continuation", "acp"]).expect("bare flag");
        assert_eq!(cli.options.self_continuation, Some(true));
        let cli = Cli::try_parse_from(["freehands", "tui", "--self-continuation=false"])
            .expect("opt out");
        assert_eq!(cli.options.self_continuation, Some(false));
    }
    #[test]
    fn parallel_reads_limit() {
        let cli = Cli::try_parse_from(["freehands", "--parallel-reads", "acp"]).expect("bare flag");
        assert_eq!(cli.options.parallel_reads.expect("bare").get(), 4);
        let cli = Cli::try_parse_from(["freehands", "tui", "--parallel-reads", "2"])
            .expect("explicit limit");
        assert_eq!(cli.options.parallel_reads.expect("explicit").get(), 2);
        assert!(Cli::try_parse_from(["freehands", "--parallel-reads", "0"]).is_err());
    }
}
