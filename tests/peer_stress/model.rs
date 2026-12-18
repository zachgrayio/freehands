//! A loopback Responses endpoint captures exactly what the agent sends. No API
//! credentials, provider calls, or access to private reservation state.
use super::{Group, WAIT};
use anyhow::{Context, Result, ensure};
use freehands::{
    agent::{Agent, Control},
    session::undo::Snapshots,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, accept_async,
    tungstenite::{Error as WsError, Message, error::ProtocolError},
};
use uuid::Uuid;

type Socket = WebSocketStream<TcpStream>;
pub struct Model {
    listener: TcpListener,
    socket: Option<Socket>,
}
impl Model {
    async fn reply(&mut self, item: Value) -> Result<()> {
        let ws = self.socket.as_mut().context("missing request socket")?;
        let response = json!({"type":"response.completed","response":{"id":Uuid::new_v4().to_string(),"output":[item]}});
        ws.send(Message::text(response.to_string())).await?;
        Ok(())
    }
    // Long stress phases can exceed the transport's idle reuse window. The
    // next request then arrives on a new socket. Only replace an idle socket
    // before receiving a frame; never replay a request or retry a reply.
    async fn request(&mut self) -> Result<Value> {
        if let Some(ws) = self.socket.as_mut() {
            match ws.next().await {
                None
                | Some(Ok(Message::Close(_)))
                | Some(Err(WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake))) => (),
                Some(Err(WsError::Io(e))) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
                Some(frame) => {
                    return Ok(serde_json::from_str(frame?.to_text()?)?);
                }
            }
        }
        let ws = self
            .socket
            .insert(accept_async(self.listener.accept().await?.0).await?);
        let frame = ws.next().await.context("agent closed the new socket")??;
        Ok(serde_json::from_str(frame.to_text()?)?)
    }

    pub async fn bind() -> Result<Self> {
        Ok(Self {
            listener: TcpListener::bind("127.0.0.1:0").await?,
            socket: None,
        })
    }
    pub fn url(&self) -> Result<String> {
        Ok(format!("http://{}/v1", self.listener.local_addr()?))
    }
    pub async fn turn(&mut self, agent: &mut Agent, contention: Option<&Group>) -> Result<String> {
        self.exchange(agent, contention, false).await
    }
    pub async fn read(&mut self, agent: &mut Agent) -> Result<()> {
        self.exchange(agent, None, true).await?;
        Ok(())
    }
    async fn exchange(
        &mut self,
        agent: &mut Agent,
        contention: Option<&Group>,
        read: bool,
    ) -> Result<String> {
        let server = async {
            let body = self.request().await?;
            let last = body["input"]
                .as_array()
                .and_then(|a| a.last())
                .context("empty input")?;
            let text = last["content"][0]["text"].as_str().unwrap_or_default();
            let tail =
                if last["role"] == "developer" && text.starts_with("[harness · workspace peers") {
                    text
                } else {
                    ""
                };
            ensure!(tail.chars().count() <= 2000, "peer digest exceeded budget");
            if read {
                // Session-local Markdown writes must run serially in this agent,
                // but must not contend for a workspace reservation.
                let args = json!({"description":"read while reserved", "editing":[],
                    "command": r#"cat own-0.txt && echo 'Read under claim' > "$FREEHANDS_SESSION/shared.md""#});
                self.reply(json!({"type":"function_call","id":"fc_read","call_id":"read","name":"bash","arguments":args.to_string()})).await?;
                let followup = self.request().await?;
                ensure!(
                    followup["input"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|v| v["type"]
                            == "function_call_output"
                            && v["call_id"] == "read"
                            && v["output"].as_str().is_some_and(
                                |text| text.starts_with("done") && text.contains("exit 0")
                            ))),
                    "read did not complete under a live claim"
                );
            }
            if let Some(g) = contention {
                // Every request must be frozen before a contender can write.
                g.barrier("observed").await?;
                let args = json!({"description":"contend for winner", "command":format!("echo {} >> winner",g.i),"editing":["winner"]});
                self.reply(json!({"type":"function_call","id":"fc_win","call_id":"win","name":"bash","arguments":args.to_string()})).await?;
                let followup = self.request().await?;
                let result = followup["input"]
                    .as_array()
                    .and_then(|a| {
                        a.iter()
                            .find(|v| v["type"] == "function_call_output" && v["call_id"] == "win")
                    })
                    .and_then(|v| v["output"].as_str())
                    .context("missing Bash result")?;
                ensure!(
                    result.contains("exit 0") || result.contains("invalidated"),
                    "unexpected Bash result: {result}"
                );
            }
            self.reply(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]})).await?;
            Ok::<_, anyhow::Error>(tail.to_owned())
        };
        let (mut control, _events) = Control::new();
        let turn = if read || contention.is_some() {
            let checkpoint = Arc::new(
                Snapshots::new(&agent.session)?
                    .checkpoint_for("coordinate", true)
                    .await?,
            );
            control.workspace = Some(tokio::sync::watch::channel(Some(checkpoint.clone())).1);
            Some(checkpoint)
        } else {
            None
        };
        let (tail, ()) = timeout(WAIT * 2, async {
            tokio::try_join!(server, agent.turn("coordinate", &control))
        })
        .await
        .context("provider deadline")??;
        if let Some(turn) = turn {
            turn.finish().await?;
        }
        Ok(tail)
    }
}

impl Model {
    pub async fn edit(
        &mut self,
        agent: &mut Agent,
        command: &str,
        editing: &[String],
        description: &str,
    ) -> Result<()> {
        let turn = Arc::new(
            Snapshots::new(&agent.session)?
                .checkpoint_for("adapter", true)
                .await?,
        );
        let (mut control, _events) = Control::new();
        control.workspace = Some(tokio::sync::watch::channel(Some(turn.clone())).1);
        let server = async {
            let body = self.request().await?;
            let text = body["input"]
                .as_array()
                .and_then(|a| a.last())
                .context("missing peer instructions")?
                .to_string();
            ensure!(
                text.contains("$FREEHANDS_SESSION/shared.md") && !text.contains("private request"),
                "incorrect peer tail: {text}"
            );
            let id = Uuid::new_v4().to_string();
            let args = json!({"description":description,"command":command,"editing":editing});
            self.reply(json!({"type":"function_call","id":format!("fc_{id}"),"call_id":id,"name":"bash","arguments":args.to_string()})).await?;
            let followup = self.request().await?;
            let output = followup["input"]
                .as_array()
                .and_then(|a| {
                    a.iter()
                        .find(|v| v["type"] == "function_call_output" && v["call_id"] == id)
                })
                .and_then(|v| v["output"].as_str())
                .context("no execution result")?;
            ensure!(output.contains("exit 0"), "{command}: {output}");
            self.reply(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]})).await
        };
        timeout(WAIT, async {
            tokio::try_join!(server, agent.turn("private request", &control))
        })
        .await??;
        turn.finish().await?;
        Ok(())
    }
}

#[tokio::test]
async fn loopback_accepts_idle_socket_replacement() -> Result<()> {
    let mut model = Model::bind().await?;
    let url = format!("ws://{}", model.listener.local_addr()?);
    let client = async {
        for n in 0..2 {
            let (mut socket, _) = tokio_tungstenite::connect_async(&url).await?;
            socket.send(Message::text(n.to_string())).await?;
            ensure!(socket.next().await.context("no response")??.is_text());
            // Drop without a closing handshake, as the idle transport does.
        }
        anyhow::Ok(())
    };
    let server = async {
        for n in 0..2 {
            assert_eq!(model.request().await?, json!(n));
            model.reply(json!(n)).await?;
        }
        anyhow::Ok(())
    };
    timeout(WAIT, async { tokio::try_join!(client, server) }).await??;
    Ok(())
}
