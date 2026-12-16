//! Host-only worker. Stdout is reserved for newline-delimited JSON with Harbor.
//! No model-generated command executes on the host, even if the bridge exits.
use anyhow::{Context, Result, ensure};
use freehand::{
    agent::{Agent, Control},
    auth::{Auth, BASE, Settings},
    session::{Mode, Session},
    shell::{Args, Runner},
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

fn send(v: Value) -> Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{v}")?;
    stdout.flush()?;
    Ok(())
}
fn receive() -> Result<Value> {
    let mut line = String::new();
    ensure!(
        io::stdin().lock().take(16 << 20).read_line(&mut line)? > 0,
        "Harbor closed the control pipe"
    );
    ensure!(line.ends_with('\n'), "Oversized or incomplete Harbor frame");
    Ok(serde_json::from_str(&line)?)
}
// Do not tie up a runtime worker or join a stuck pipe during shutdown.
// A timeout is terminal: this protocol has no IDs to disambiguate late replies.
async fn bridge<T: Send + 'static>(
    secs: u64,
    op: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(op());
    });
    tokio::time::timeout(std::time::Duration::from_secs(secs), rx)
        .await
        .context("Harbor deadline exceeded")?
        .context("Harbor worker stopped")?
}
struct Harbor;
impl Runner for Harbor {
    fn transcript(&self, _: &Path) -> PathBuf {
        "/tmp/.assistant1/transcript.json".into()
    }
    async fn execute(
        &mut self,
        args: &Args,
        _: &Path,
        _: &Path,
        output: &Path,
        cancel: &CancellationToken,
    ) -> Result<(String, i32)> {
        let secs = args.timeout_s.unwrap_or(120);
        ensure!((1..=86400).contains(&secs), "Invalid timeout");
        let file = output
            .file_name()
            .context("Missing output file name")?
            .to_string_lossy();
        let op = json!({"op":"bash","command":args.command,"timeout":secs,"output":file});
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => anyhow::bail!("Interrupted"),
            r = bridge(secs + 10, move || {send(op)?; receive()}) => r,
        };
        if result.is_err() {
            cancel.cancel();
        }
        let result = result?;
        Ok((
            result["text"].as_str().context("Missing result")?.into(),
            result["code"].as_i64().context("Missing exit code")? as i32,
        ))
    }
}
fn main() -> Result<()> {
    freehand::run(start())
}

async fn start() -> Result<()> {
    let init = bridge(60, receive).await?;
    let mode: Mode = serde_json::from_value(init["memory_mode"].clone())?;
    let home = PathBuf::from(init["home"].as_str().context("Missing log directory")?);
    let model = init["model"]
        .as_str()
        .context("Missing model")?
        .trim_start_matches("openai/");
    let effort = init["effort"]
        .as_str()
        .context("Missing reasoning effort")?;
    // A local usage meter must never receive the checkout's provider credential.
    let (base, key) = match std::env::var("FREEHAND_METER_PORT") {
        Ok(port) => (
            format!("http://127.0.0.1:{}/v1", port.parse::<u16>()?),
            Some(std::env::var("FREEHAND_METER_TOKEN").context("Missing local meter token")?),
        ),
        Err(_) => (
            BASE.into(),
            std::env::var("OPENAI_API_KEY").ok().or_else(|| {
                dotenvy::from_path_iter(".env")
                    .ok()?
                    .flatten()
                    .find(|(k, _)| k == "OPENAI_API_KEY")
                    .map(|(_, v)| v)
            }),
        ),
    };
    let mut settings = Settings::new(home.clone(), base, Auth::Api, key)?;
    if let Some(limit) = init.get("max_turns") {
        settings.max_turns = Some(
            limit
                .as_u64()
                .and_then(std::num::NonZeroU64::new)
                .context("Expected a positive max_turns")?,
        );
    }
    settings.token(mode, None).await?;
    let mut session = Session::open(
        &home,
        Path::new(init["cwd"].as_str().unwrap_or("/app")),
        mode,
        model.into(),
        effort.into(),
        None,
    )?;
    if let Some(threshold) = init.get("compaction_threshold") {
        anyhow::ensure!(
            mode == Mode::Local,
            "compaction_threshold requires self mode"
        );
        session.meta.compaction.enabled = true;
        session.meta.compaction.threshold_tokens = Some(
            threshold
                .as_u64()
                .and_then(std::num::NonZeroU64::new)
                .context("Expected a positive compaction_threshold")?,
        );
    }
    let ready = json!({"op":"ready","session_id":session.meta.id});
    bridge(10, move || send(ready)).await?;
    let mut agent = Agent::with_runner(
        settings,
        session,
        init["context"].as_str().context("Missing context")?.into(),
        Harbor,
    );
    let (control, _) = Control::new();
    agent
        .turn(
            init["instruction"]
                .as_str()
                .context("Missing instruction")?,
            &control,
        )
        .await?;
    let done = json!({"op":"done","usage":agent.session.meta});
    bridge(10, move || send(done)).await
}
