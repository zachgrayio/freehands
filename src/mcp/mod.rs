//! MCP command surface, user configuration and result presentation.
mod bridge;
mod client;

/// A configured HTTP or stdio server. Values remain unexpanded on disk.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct Server {
    url: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<std::collections::HashMap<String, String>>,
}
impl Server {
    /// Check transport selection without resolving secrets or starting a process.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            matches!((&self.url, &self.command), (Some(s), None) | (None, Some(s)) if !s.trim().is_empty()),
            "Expected either url or command"
        );
        Ok(())
    }
}

pub(crate) use bridge::reserve_names;
pub(crate) use client::{Client, connect, invoke};

use crate::{config, configure};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

/// CLI and ACP subcommands for managing MCP servers and calling their tools.
#[non_exhaustive]
#[derive(Subcommand, serde::Deserialize, serde::Serialize)]
pub enum Command {
    /// Print configured and active session MCP server names.
    List,
    /// Save a new user-level MCP server in `config.json`.
    Add {
        /// Server identifier.
        server: String,
        /// Streamable HTTP endpoint URL.
        #[arg(long, conflicts_with = "command")]
        url: Option<String>,
        /// Stdio server executable and arguments.
        #[arg(last = true, required_unless_present = "url")]
        command: Vec<String>,
    },
    /// Remove a user-level MCP server from `config.json`.
    Remove {
        /// Server identifier to remove.
        server: String,
    },
    /// List tools exposed by a server, or inspect one tool's schema.
    Tools {
        /// Server identifier.
        server: String,
        /// Optional tool name filter.
        tool: Option<String>,
    },
    /// Invoke a tool on a server with a JSON argument object.
    Call {
        /// Server identifier.
        server: String,
        /// Tool name to invoke.
        tool: String,
        /// JSON object of tool arguments.
        #[arg(default_value = "{}")]
        arguments: String,
    },
}
/// Return the names of all user-level MCP servers saved in `config.json`.
pub fn names(home: &Path) -> Result<Vec<String>> {
    Ok(
        match config(home)?.get_mut("mcp_servers").map(Value::take) {
            Some(Value::Object(servers)) => servers.into_iter().map(|(name, _)| name).collect(),
            _ => Vec::new(),
        },
    )
}

/// Execute an MCP management or tool-invocation command.
pub async fn run(home: &Path, cmd: Command) -> Result<()> {
    let name = match &cmd {
        Command::List => {
            let mut names = names(home)?;
            if let Some((reserved, active)) = bridge::names()? {
                names.retain(|n| !reserved.contains(n));
                names.extend(active);
            }
            println!("{}", names.join("\n"));
            return Ok(());
        }
        Command::Add {
            server,
            url,
            command,
        } => {
            let spec = if let Some(url) = url {
                json!({"url":url})
            } else {
                ensure!(!command.is_empty(), "Missing command");
                json!({"command":command[0],"args":command[1..]})
            };
            return configure(home, |v| v["mcp_servers"][server] = spec);
        }
        Command::Remove { server } => {
            return configure(home, |v| {
                if let Some(m) = v["mcp_servers"].as_object_mut() {
                    m.remove(server);
                }
            });
        }
        Command::Tools { server, .. } | Command::Call { server, .. } => server,
    };
    if let Some(data) = bridge::forward(name, &cmd).await? {
        return print(&cmd, data).await;
    }
    let cfg = config(home)?;
    let spec = &cfg["mcp_servers"][name];
    ensure!(spec.is_object(), "Unknown server {name}");
    tokio::time::timeout(Duration::from_secs(110), async {
        let service = connect(spec, None).await?;
        let data = invoke(&service, &cmd).await?;
        service.cancel().await?;
        print(&cmd, data).await
    })
    .await
    .context("MCP command deadline exceeded")?
}

async fn print(cmd: &Command, mut data: Value) -> Result<()> {
    match cmd {
        Command::Tools { .. } => {
            for t in data.as_array().context("Missing tool list")? {
                println!("{}", serde_json::to_string_pretty(t)?);
            }
        }
        Command::Call { .. } => {
            if let Some(parts) = data["content"].as_array_mut() {
                for part in parts {
                    if let Some(encoded) = part["data"].as_str() {
                        use base64::Engine;
                        let dir = std::env::var_os("FREEHANDS_SESSION")
                            .map(|s| std::path::PathBuf::from(s).join("outputs"))
                            .unwrap_or_else(std::env::temp_dir);
                        tokio::fs::create_dir_all(&dir).await?;
                        let path = dir.join(format!("mcp-{}.bin", uuid::Uuid::new_v4()));
                        tokio::fs::write(
                            &path,
                            base64::engine::general_purpose::STANDARD.decode(encoded)?,
                        )
                        .await?;
                        part["data"] = json!(path);
                    }
                }
            }
            println!("{}", serde_json::to_string_pretty(&data)?);
        }
        _ => unreachable!(),
    }
    Ok(())
}
