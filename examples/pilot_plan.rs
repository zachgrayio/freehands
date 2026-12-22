//! Host-only pilot transport. Never export or print the ChatGPT credential.
use anyhow::{Result, ensure};
use freehands::{
    auth::{Auth, BASE, Settings},
    session::Mode,
};
use futures_util::{SinkExt, StreamExt};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    time::timeout,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let home = std::env::var_os("FREEHANDS_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|p| p.join(".freehands")))
        .ok_or_else(|| anyhow::anyhow!("Missing home directory"))?;
    let settings = Settings::new(home, BASE.into(), Auth::Chatgpt, None)?;
    let arg = std::env::args().nth(1).unwrap_or_default();
    if arg == "--check" {
        let models = settings.models(Mode::Local).await?;
        ensure!(
            models.contains(&std::env::args().nth(2).unwrap_or_default()),
            "Model not listed for this login"
        );
        return Ok(());
    }
    ensure!(arg == "--relay", "Expected --check MODEL or --relay");
    let mut req =
        format!("{}/responses", BASE.replacen("https", "wss", 1)).into_client_request()?;
    let token = settings.token(Mode::Local, None).await?;
    let mut auth =
        format!("Bearer {token}").parse::<tokio_tungstenite::tungstenite::http::HeaderValue>()?;
    auth.set_sensitive(true);
    req.headers_mut().insert("authorization", auth);
    req.headers_mut()
        .insert("session_id", uuid::Uuid::new_v4().to_string().parse()?);
    let (ws, _) = timeout(Duration::from_secs(20), connect_async(req))
        .await?
        .map_err(|_| anyhow::anyhow!("ChatGPT WebSocket unavailable"))?;
    let (mut sink, mut source) = ws.split();
    let mut output = tokio::io::stdout();
    // Advertise the idle probe separately: older helpers forward every line
    // as a model request. Control lines are never Responses JSON.
    let mut probe = None;
    output.write_all(b"ready ping\n").await?;
    output.flush().await?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(line) if line == "ping" => {
                    let nonce = uuid::Uuid::new_v4().into_bytes();
                    probe = Some(nonce);
                    sink.send(Message::Ping(nonce.to_vec().into())).await?;
                }
                Some(line) => sink.send(Message::Text(line.into())).await?,
                None => break,
            },
            frame = source.next() => match frame.transpose()? {
                Some(Message::Text(text)) => {
                    ensure!(probe.is_none() && !text.contains('\n'), "Expected single-line JSON");
                    output.write_all(text.as_bytes()).await?;
                    output.write_all(b"\n").await?;
                    output.flush().await?;
                }
                Some(Message::Ping(_)) => sink.flush().await?,
                Some(Message::Pong(data)) => {
                    if probe.is_some_and(|nonce| data.as_ref() == nonce) {
                        probe = None;
                        output.write_all(b"pong\n").await?;
                        output.flush().await?;
                    }
                }
                _ => break,
            }
        }
    }
    Ok(())
}
