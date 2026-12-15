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
    io::{self, Write},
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
        io::stdin().read_line(&mut line)? > 0,
        "Harbor closed the control pipe"
    );
    Ok(serde_json::from_str(&line)?)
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
        _: &CancellationToken,
    ) -> Result<(String, i32)> {
        let secs = args.timeout_s.unwrap_or(120);
        ensure!((1..=86400).contains(&secs), "Invalid timeout");
        let op = json!({"op":"bash","command":args.command,"timeout":secs,"output":output.file_name().unwrap().to_string_lossy()});
        let result = tokio::task::spawn_blocking(move || {
            send(op)?;
            receive()
        })
        .await??;
        Ok((
            result["text"].as_str().context("Missing result")?.into(),
            result["code"].as_i64().context("Missing exit code")? as i32,
        ))
    }
}
#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let init = receive()?;
    let mode: Mode = serde_json::from_value(init["memory_mode"].clone())?;
    let home = PathBuf::from(init["home"].as_str().context("Missing log directory")?);
    let model = init["model"]
        .as_str()
        .context("Missing model")?
        .trim_start_matches("openai/");
    let effort = init["effort"]
        .as_str()
        .context("Missing reasoning effort")?;
    let key = std::env::var("OPENAI_API_KEY").ok().or_else(|| {
        dotenvy::from_path_iter(".env")
            .ok()?
            .flatten()
            .find(|(k, _)| k == "OPENAI_API_KEY")
            .map(|(_, v)| v)
    });
    let settings = Settings::new(home.clone(), BASE.into(), Auth::Api, key)?;
    settings.token(mode, None).await?;
    let session = Session::open(
        &home,
        Path::new("/app"),
        mode,
        model.into(),
        effort.into(),
        None,
    )?;
    send(json!({"op":"ready","session_id":session.meta.id}))?;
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
    send(json!({"op":"done","usage":agent.session.meta}))
}
