//! Noninteractive frontend. Same local agent and workspace as interactive sessions.
use anyhow::{Result, ensure};
use freehands::{
    agent::{Agent, Control, Event},
    auth::Settings,
    session::{Mode, Session, undo::Snapshots},
    workspace::Project,
};
use std::{
    io::{Read, Write},
    num::NonZeroU64,
    path::PathBuf,
};

#[derive(clap::Args)]
pub(super) struct Args {
    /// Task text, or - to read UTF-8 from stdin.
    #[arg(default_value = "-")]
    prompt: String,
    /// Emit one JSON object containing the final answer, session ID and usage.
    #[arg(long)]
    json: bool,
    /// Emit a ready record, read one JSON string line, then hold after the result until stdin closes.
    #[arg(long, requires = "json", conflicts_with = "prompt")]
    sync: bool,
    /// Join other interactive and peered sessions in this workspace (default: solo).
    #[arg(long)]
    peer: bool,
    /// Maximum model steps before returning an error.
    #[arg(long, default_value = "1000")]
    max_turns: NonZeroU64,
    /// Enable local compaction at this token threshold (SELF only).
    #[arg(long)]
    compaction_threshold: Option<NonZeroU64>,
    /// Allow plaintext API requests to a private IPv4 address. Only use a scoped proxy token.
    #[arg(long, requires = "auth")]
    pub(super) allow_private_http: bool,
}

pub(super) async fn run(
    args: Args,
    mut settings: Settings,
    cwd: PathBuf,
    mode: Mode,
    model: String,
    effort: String,
) -> Result<()> {
    let mut prompt = args.prompt;
    if !args.sync {
        if prompt == "-" {
            prompt.clear();
            std::io::stdin().read_to_string(&mut prompt)?;
        }
        ensure!(!prompt.trim().is_empty(), "Expected a nonempty task");
    }
    settings.headless = true;
    settings.max_turns = Some(args.max_turns);
    let home = &settings.home;
    let project = Project::new(&cwd, &freehands::config(home)?);
    let context = if args.peer {
        project.context_for(home, &cwd, settings.tool)?
    } else {
        project.solo_exec_context(home, &cwd, settings.tool)?
    };
    let mut session = Session::open(home, &cwd, mode, model, effort, None)?;
    if let Some(threshold) = args.compaction_threshold {
        ensure!(
            mode == Mode::Local,
            "--compaction-threshold requires --memory self"
        );
        session.meta.compaction.enabled = true;
        session.meta.compaction.threshold_tokens = Some(threshold);
    }
    let mut agent = Agent::new(settings, session, context.block);
    if args.peer {
        agent.join_workspace().await?;
        if let Some(warning) = agent.peering_warning() {
            eprintln!("{warning}");
        }
    }
    if args.sync {
        // Only signal readiness once this session is visible to its peers.
        println!("{}", serde_json::json!({"ready": true}));
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        prompt = serde_json::from_str(&line)?;
        ensure!(!prompt.trim().is_empty(), "Expected a nonempty task");
    }
    let result = execute(&mut agent, prompt, args.json, args.peer).await;
    if args.sync {
        // Even a failed turn (e.g. budget stop) must not change the roster
        // while another participant is still working.
        if result.is_err() {
            println!("{}", serde_json::json!({"failed": true}));
        }
        std::io::stdout().flush()?;
        ensure!(
            std::io::stdin().read_line(&mut String::new())? == 0,
            "Expected EOF after one task"
        );
    }
    result
}

async fn execute(agent: &mut Agent, prompt: String, json: bool, peer: bool) -> Result<()> {
    let (answer, calls) = {
        let (mut control, mut events) = Control::new();
        let cancel = control.cancel.clone();
        let turn = async {
            let checkpoint = if peer {
                control
                    .checkpoint(Snapshots::new(&agent.session), &prompt)
                    .await
            } else {
                None
            };
            let result = agent.turn(prompt, &control).await;
            if let Some(turn) = checkpoint
                && let Err(error) = turn.finish().await
            {
                eprintln!("Warning: cannot finalize workspace snapshot: {error}");
            }
            drop(control);
            result
        };
        let collect = async {
            let mut answer = String::new();
            let mut calls = 0u64;
            while let Some(event) = events.recv().await {
                match event {
                    Event::Waiting => answer.clear(),
                    Event::Text(text) | Event::UnstreamedText(text) => answer.push_str(&text),
                    Event::ToolResult { .. } => calls += 1,
                    Event::SnapshotWarning { reason, impact } => {
                        eprintln!("Warning: snapshots unavailable: {reason}. {impact}");
                    }
                    _ => (),
                }
            }
            (answer, calls)
        };
        let run = async { tokio::join!(turn, collect) };
        tokio::pin!(run);
        let (result, (answer, calls)) = tokio::select! {
            done = &mut run => done,
            _ = tokio::signal::ctrl_c() => {
                cancel.cancel();
                run.await
            }
        };
        result?;
        (answer, calls)
    };
    if json {
        let m = &agent.session.meta;
        let output = serde_json::json!({
            "answer": answer, "session_id": m.id, "tool": agent.settings.tool,
            "tool_calls": calls, "transcript_edits": agent.session.transcript_edits,
            "usage": { "input": m.input, "cached": m.cached, "output": m.output,
                       "calls": m.calls, "cost": (!m.cost_unknown).then_some(m.cost) }
        });
        println!("{output}");
    } else {
        println!("{answer}");
    }
    Ok(())
}
