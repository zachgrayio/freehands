//! Session MCP connections live in the agent, not the short-lived CLI child.
//! Each Bash invocation gets a fresh authenticated loopback endpoint. Dropping
//! the invocation drops pending requests; only idle clients return to the pool.
use crate::{atomic, mcp, session::Session, shell};
use agent_client_protocol_schema::v1::McpServer;
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Mutex,
    time::timeout,
};
use tokio_util::{
    codec::{Framed, LinesCodec},
    sync::CancellationToken,
};

pub(crate) const BRIDGE: &str = "FREEHAND_ACP_BRIDGE";
const RESERVED: &str = "acp_names.json";
const DEADLINE: Duration = Duration::from_secs(110);
type Names = BTreeSet<String>;
struct Slot {
    spec: Value,
    client: Mutex<Option<mcp::Client>>,
}
pub(super) struct Bindings {
    slots: BTreeMap<String, Slot>,
    home: PathBuf,
    pub instructions: String,
}
fn reserved(dir: &Path) -> Result<Names> {
    let path = dir.join(RESERVED);
    if !path.try_exists()? {
        return Ok(Names::new());
    }
    Ok(serde_json::from_reader(std::fs::File::open(path)?)?)
}
impl Bindings {
    pub fn clients(self) -> impl Iterator<Item = mcp::Client> {
        self.slots
            .into_values()
            .filter_map(|s| s.client.into_inner())
    }
    pub fn new(home: &Path, session: &Session, servers: Vec<McpServer>) -> Result<Self> {
        ensure!(servers.len() <= 64, "Too many MCP servers");
        let mut slots = BTreeMap::new();
        let globals = mcp::names(home)?;
        for server in servers {
            let (name, spec) = match server {
                McpServer::Stdio(s) => {
                    ensure!(!s.command.as_os_str().is_empty(), "Missing command");
                    let mut env = BTreeMap::new();
                    for var in s.env {
                        ensure!(
                            !var.name.is_empty()
                                && !var.name.contains(['=', '\0'])
                                && !var.value.contains('\0'),
                            "Invalid environment"
                        );
                        ensure!(
                            env.insert(var.name, var.value).is_none(),
                            "Duplicate variable"
                        );
                    }
                    (s.name, json!({"command":s.command,"args":s.args,"env":env}))
                }
                McpServer::Http(s) => {
                    let url = reqwest::Url::parse(&s.url)?;
                    ensure!(
                        matches!(url.scheme(), "http" | "https")
                            && url.username().is_empty()
                            && url.password().is_none(),
                        "Invalid MCP URL"
                    );
                    let mut headers = BTreeMap::new();
                    for h in s.headers {
                        let key = h.name.parse::<reqwest::header::HeaderName>()?;
                        h.value.parse::<reqwest::header::HeaderValue>()?;
                        ensure!(
                            headers.insert(key.to_string(), h.value).is_none(),
                            "Duplicate header"
                        );
                    }
                    (s.name, json!({"url":s.url,"headers":headers}))
                }
                _ => bail!("Unsupported MCP transport"),
            };
            ensure!(
                name.len() <= 128
                    && name
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                "Invalid name"
            );
            ensure!(
                !globals.contains(&name) && !slots.contains_key(&name),
                "Duplicate MCP server"
            );
            slots.insert(
                name,
                Slot {
                    spec,
                    client: Mutex::new(None),
                },
            );
        }
        let mut known = reserved(&session.dir)?;
        known.extend(slots.keys().cloned());
        let mut instructions = String::new();
        if !known.is_empty() {
            atomic(&session.dir.join(RESERVED), &known)?;
            let names = slots.keys().cloned().collect::<Vec<_>>().join(", ");
            let exe = std::env::current_exe()?
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
                .replace(char::from(39), r#"'"'"'"#);
            instructions = format!(
                " Current editor MCP servers (replaces earlier editor lists): [{names}]. Run '{exe}' mcp tools SERVER or '{exe}' mcp call SERVER TOOL JSON via bash."
            );
        }
        Ok(Self {
            slots,
            home: home.into(),
            instructions,
        })
    }
    pub async fn execute(
        &self,
        args: &shell::Args,
        cwd: &Path,
        dir: &Path,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<(String, i32)> {
        let mut env = vec![("FREEHAND_HOME", self.home.as_os_str())];
        if self.slots.is_empty() {
            return shell::run_with_env(args, cwd, dir, path, cancel, &env).await;
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let nonce = uuid::Uuid::new_v4().to_string();
        let endpoint = format!(
            "{}:{nonce}:{}",
            listener.local_addr()?.port(),
            self.slots.keys().cloned().collect::<Vec<_>>().join(",")
        );
        env.push((BRIDGE, endpoint.as_ref()));
        let run = shell::run_with_env(args, cwd, dir, path, cancel, &env);
        tokio::pin!(run);
        let mut calls = FuturesUnordered::new();
        loop {
            tokio::select! {
                biased;
                result=&mut run=>return result,
                Some(_)=calls.next(), if !calls.is_empty()=>{},
                conn=listener.accept(), if calls.len()<64=>{
                    calls.push(timeout(DEADLINE,self.handle(conn?.0,&nonce,cwd)));
                }
            }
        }
    }
    async fn handle(&self, stream: TcpStream, nonce: &str, cwd: &Path) -> Result<()> {
        let mut wire = Framed::new(stream, LinesCodec::new_with_max_length(1 << 20));
        let msg = wire.next().await.context("Disconnected")??;
        let (key, cmd): (String, mcp::Command) = serde_json::from_str(&msg)?;
        ensure!(key == nonce, "Invalid binding");
        let server = match &cmd {
            mcp::Command::Tools { server, .. } | mcp::Command::Call { server, .. } => server,
            _ => bail!("Invalid operation"),
        };
        let slot = self.slots.get(server).context("Missing server")?;
        let mut guard = slot.client.try_lock().context("Server busy")?;
        let result = tokio::select! {
            _=wire.next()=>bail!("Client disconnected"),
            result=async {
                let client=match guard.take(){
                    Some(c) if !c.is_closed()=>c,
                    _=>mcp::connect(&slot.spec,Some(cwd)).await?,
                };
                let data=mcp::invoke(&client,&cmd).await?;
                *guard=Some(client);
                Ok::<_,anyhow::Error>(data)
            }=>result?,
        };
        wire.send(serde_json::to_string(&result)?).await?;
        Ok(())
    }
}

pub(crate) fn names() -> Result<Option<(Names, Names)>> {
    let Some(dir) = std::env::var_os("ASSISTANT_SESSION") else {
        return Ok(None);
    };
    let reserved = reserved(Path::new(&dir))?;
    let active = std::env::var(BRIDGE)
        .ok()
        .and_then(|s| {
            s.split(':')
                .nth(2)
                .map(|list| list.split(',').map(String::from).collect())
        })
        .unwrap_or_default();
    Ok(Some((reserved, active)))
}

pub(crate) async fn forward(name: &str, cmd: &mcp::Command) -> Result<Option<Value>> {
    let Some((reserved, active)) = names()? else {
        return Ok(None);
    };
    if !active.contains(name) {
        ensure!(!reserved.contains(name), "Editor MCP server disconnected");
        return Ok(None);
    }
    let endpoint = std::env::var(BRIDGE)?;
    let mut parts = endpoint.split(':');
    let port = parts.next().context("Missing port")?.parse::<u16>()?;
    let key = parts.next().context("Missing token")?;
    timeout(Duration::from_secs(115), async {
        let socket = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await?;
        let mut wire = Framed::new(socket, LinesCodec::new_with_max_length(16 << 20));
        wire.send(serde_json::to_string(&(key, cmd))?).await?;
        let reply = wire
            .next()
            .await
            .context("Editor server busy or unavailable")??;
        Ok(Some(serde_json::from_str(&reply)?))
    })
    .await?
}
