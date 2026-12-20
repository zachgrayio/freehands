//! Session MCP connections live in the agent, not the short-lived CLI child.
//! Each Bash invocation gets a fresh authenticated loopback endpoint. Dropping
//! the invocation drops pending requests; only idle clients return to the pool.
use crate::{mcp, session::Session, shell};
use agent_client_protocol_schema::v1::McpServer;
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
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

const DEADLINE: Duration = Duration::from_secs(110);
struct Slot {
    spec: Value,
    client: Mutex<Option<mcp::Client>>,
}
pub(super) struct Bindings {
    slots: BTreeMap<String, Slot>,
    names: String,
    home: PathBuf,
    pub instructions: String,
}
impl Bindings {
    pub fn clients(self) -> impl Iterator<Item = mcp::Client> {
        self.slots
            .into_values()
            .filter_map(|s| s.client.into_inner())
    }
    fn parse(servers: Vec<McpServer>) -> Result<BTreeMap<String, Slot>> {
        ensure!(servers.len() <= 64, "Too many MCP servers");
        let mut slots = BTreeMap::new();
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
            ensure!(!slots.contains_key(&name), "Duplicate MCP server");
            slots.insert(
                name,
                Slot {
                    spec,
                    client: Mutex::new(None),
                },
            );
        }
        Ok(slots)
    }

    // Normalize names, headers and environment ordering just as at first open.
    // Never log, persist or return binding values (they may contain secrets).
    pub fn matches(&self, servers: Vec<McpServer>) -> bool {
        Self::parse(servers).is_ok_and(|slots| {
            slots.len() == self.slots.len()
                && slots.iter().all(|(name, slot)| {
                    self.slots
                        .get(name)
                        .is_some_and(|live| live.spec == slot.spec)
                })
        })
    }

    pub fn new(
        home: &Path,
        session: &Session,
        servers: Vec<McpServer>,
        globals: &[String],
        mode: shell::ToolMode,
    ) -> Result<Self> {
        let slots = Self::parse(servers)?;
        ensure!(
            !slots.keys().any(|name| globals.contains(name)),
            "Duplicate MCP server"
        );
        let names = slots
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",");
        let mut instructions = String::new();
        if mcp::reserve_names(&session.dir, slots.keys().cloned())? {
            let names = names.replace(',', ", ");
            let exe = std::env::current_exe()?
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            let usage = match mode {
                shell::ToolMode::Ocaml => shell::notebook_mcp(&exe),
                shell::ToolMode::Bash => {
                    let exe = exe.replace(char::from(39), r#"'"'"'"#);
                    format!(
                        "Run '{exe}' mcp tools SERVER or '{exe}' mcp call SERVER TOOL JSON via bash."
                    )
                }
            };
            instructions = format!(
                " Current editor MCP servers (replaces earlier editor lists): [{names}]. {usage}"
            );
        }
        Ok(Self {
            slots,
            names,
            home: home.into(),
            instructions,
        })
    }
    pub async fn execute(
        &self,
        shell: &shell::Local,
        args: &shell::Args,
        cwd: &Path,
        dir: &Path,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<(String, i32)> {
        let mut env = vec![("FREEHANDS_HOME", self.home.as_os_str())];
        if self.slots.is_empty() {
            return shell.run_with_env(args, cwd, dir, path, cancel, &env).await;
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let nonce = uuid::Uuid::new_v4().to_string();
        let endpoint = format!("{}:{nonce}:{}", listener.local_addr()?.port(), self.names);
        env.push((shell::MCP_BRIDGE, endpoint.as_ref()));
        let run = shell.run_with_env(args, cwd, dir, path, cancel, &env);
        tokio::pin!(run);
        let mut calls = FuturesUnordered::new();
        loop {
            tokio::select! {
                biased;
                result=&mut run=>return result,
                Some(_)=calls.next(), if !calls.is_empty()=>{},
                conn=listener.accept(), if calls.len()<64=>{
                    match conn {
                        Ok((stream,_)) => calls.push(timeout(DEADLINE,self.handle(stream,&nonce,cwd))),
                        Err(e) if matches!(e.kind(),std::io::ErrorKind::Interrupted|std::io::ErrorKind::ConnectionAborted|std::io::ErrorKind::ConnectionReset) => continue,
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
    }
    async fn handle(&self, stream: TcpStream, nonce: &str, cwd: &Path) -> Result<()> {
        let mut wire = Framed::new(stream, LinesCodec::new_with_max_length(1 << 20));
        let msg = wire.next().await.context("Disconnected")??;
        let response = async {
            // Never echo the request (including the binding nonce) in diagnostics.
            let (key, cmd): (String, mcp::Command) =
                serde_json::from_str(&msg).context("Invalid editor MCP request")?;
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
                        _=>shell::writers::session_scope(mcp::connect(&slot.spec,Some(cwd))).await?,
                    };
                    let data=mcp::invoke(&client,&cmd).await?;
                    *guard=Some(client);
                    Ok::<_,anyhow::Error>(data)
                }=>result?,
            };
            Ok::<_, anyhow::Error>(result)
        }
        .await
        .map_err(|e| e.to_string());
        wire.send(serde_json::to_string(&response)?).await?;
        Ok(())
    }
}
