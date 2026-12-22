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
        while let Some(ws) = self.socket.as_mut() {
            match ws.next().await {
                None
                | Some(Ok(Message::Close(_)))
                | Some(Err(WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake))) => {
                    break;
                }
                Some(Err(WsError::Io(e))) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                    break;
                }
                // Flush tungstenite's automatic reply to the agent's binary idle probe.
                Some(Ok(Message::Ping(_))) => ws.flush().await?,
                Some(Ok(Message::Pong(_))) => (),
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
                // This call reads a reserved file and writes only to its own outbox.
                let args = json!({"description":"read during edit", "editing":[],
                    "action":"eval","code": r#"cat own-0.txt && echo 'Read during edit' > "$FREEHANDS_SESSION/outbox.md""#});
                self.reply(json!({"type":"function_call","id":"fc_read","call_id":"read","name":"bash","arguments":args.to_string()})).await?;
                let followup = self.request().await?;
                ensure!(
                    followup["input"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|v| v["type"]
                            == "function_call_output"
                            && v["call_id"] == "read"
                            && v["output"].as_str().is_some_and(
                                |text| text.starts_with("done") && text.contains("eval 0")
                            ))),
                    "read did not complete during edit"
                );
            }
            if let Some(g) = contention {
                // Every request must be frozen before a contender can write.
                g.barrier("observed").await?;
                let args = json!({"description":"contend for winner", "action":"eval","code":format!("echo {} >> winner",g.i),"editing":["winner"]});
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
                    result.contains("eval 0") || result.contains("invalidated"),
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
                text.contains("$FREEHANDS_SESSION/outbox.md") && !text.contains("private request"),
                "incorrect peer tail: {text}"
            );
            let id = Uuid::new_v4().to_string();
            let args =
                json!({"description":description,"action":"eval","code":command,"editing":editing});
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
            ensure!(output.contains("eval 0"), "{command}: {output}");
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

#[tokio::test]
async fn loopback_answers_binary_idle_probe_before_next_request() -> Result<()> {
    let mut model = Model::bind().await?;
    let url = format!("ws://{}", model.listener.local_addr()?);
    let client = async {
        let (mut socket, _) = tokio_tungstenite::connect_async(&url).await?;
        socket.send(Message::text("1")).await?;
        let nonce = vec![0xff, 0x00];
        socket.send(Message::Ping(nonce.clone().into())).await?;
        assert_eq!(
            socket.next().await.context("missing pong")??,
            Message::Pong(nonce.into())
        );
        socket.send(Message::text("2")).await?;
        anyhow::Ok(())
    };
    let server = async {
        assert_eq!(model.request().await?, 1);
        assert_eq!(model.request().await?, 2);
        anyhow::Ok(())
    };
    timeout(WAIT, async { tokio::try_join!(client, server) }).await??;
    Ok(())
}
