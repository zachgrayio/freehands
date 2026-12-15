//! Global configuration and live session transports. rmcp owns JSON-RPC, SSE and child I/O.
use crate::{config, configure};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

#[derive(Subcommand, serde::Deserialize, serde::Serialize)]
pub enum Command {
    List,
    Add {
        server: String,
        #[arg(long, conflicts_with = "command")]
        url: Option<String>,
        #[arg(last = true, required_unless_present = "url")]
        command: Vec<String>,
    },
    Remove {
        server: String,
    },
    Tools {
        server: String,
        tool: Option<String>,
    },
    Call {
        server: String,
        tool: String,
        #[arg(default_value = "{}")]
        arguments: String,
    },
}
pub fn names(home: &Path) -> Result<Vec<String>> {
    Ok(config(home)?["mcp_servers"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default())
}
fn expand(s: &str) -> Result<String> {
    let mut rest = s;
    let mut out = String::new();
    while let Some((prefix, v)) = rest.split_once("${") {
        let (key, tail) = v
            .split_once('}')
            .context("Unclosed environment reference")?;
        out.push_str(prefix);
        out.push_str(&std::env::var(key).with_context(|| format!("Missing {key}"))?);
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}
pub async fn run(home: &Path, cmd: Command) -> Result<()> {
    let name = match &cmd {
        Command::List => {
            let mut names = names(home)?;
            if let Some((reserved, active)) = crate::acp::servers::names()? {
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
    if let Some(data) = crate::acp::servers::forward(name, &cmd).await? {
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

pub(crate) type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;
// A session specification is literal. Only user configuration supports ${...}.
pub(crate) async fn connect(spec: &Value, cwd: Option<&Path>) -> Result<Client> {
    let value = |s: &str| {
        if cwd.is_some() {
            Ok(s.to_owned())
        } else {
            expand(s)
        }
    };
    Ok(if let Some(url) = spec["url"].as_str() {
        let mut headers = std::collections::HashMap::new();
        if let Some(h) = spec["headers"].as_object() {
            for (k, v) in h {
                headers.insert(
                    k.parse()?,
                    value(v.as_str().context("Header value must be a string")?)?.parse()?,
                );
            }
        }
        let conf = StreamableHttpClientTransportConfig::with_uri(value(url)?)
            .custom_headers(headers)
            .max_sse_event_size(10 << 20)
            .max_json_response_size(10 << 20)
            .max_error_response_size(8192);
        let http = tokio::task::spawn_blocking(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()
        })
        .await??;
        ().serve(StreamableHttpClientTransport::with_client(http, conf))
            .await?
    } else {
        let program = value(spec["command"].as_str().context("Missing command")?)?;
        let path = tokio::task::spawn_blocking(move || which::which(program)).await??;
        let mut cmd = tokio::process::Command::new(path);
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        cmd.env_remove("OPENAI_API_KEY")
            .env_remove(crate::acp::servers::BRIDGE);
        if let Some(args) = spec["args"].as_array() {
            for a in args {
                cmd.arg(value(a.as_str().context("Expected string argument")?)?);
            }
        }
        if let Some(vars) = spec["env"].as_object() {
            for (k, v) in vars {
                cmd.env(k, value(v.as_str().context("Expected string value")?)?);
            }
        }
        let (process, _) = tokio::task::spawn_blocking(move || {
            TokioChildProcess::builder(cmd)
                .stderr(std::process::Stdio::null())
                .max_line_length(10 << 20)
                .spawn()
        })
        .await??;
        ().serve(process).await?
    })
}

pub(crate) async fn invoke(service: &Client, cmd: &Command) -> Result<Value> {
    match cmd {
        Command::Tools { tool, .. } => {
            let mut tools = Vec::new();
            let mut params = None;
            let mut remaining = 10 << 20;
            for _ in 0..64 {
                let page = service.list_tools(params).await?;
                let (values, bytes) = crate::cpu(move || -> Result<_> {
                    let bytes = serde_json::to_vec(&page.tools)?.len();
                    Ok((serde_json::to_value(page.tools)?, bytes))
                })
                .await??;
                ensure!(bytes <= remaining, "MCP tool list too large");
                remaining -= bytes;
                if let Value::Array(list) = values {
                    tools.extend(
                        list.into_iter()
                            .filter(|t| tool.as_ref().is_none_or(|name| t["name"] == *name)),
                    );
                }
                let Some(cursor) = page.next_cursor else {
                    return Ok(Value::Array(tools));
                };
                params =
                    Some(rmcp::model::PaginatedRequestParams::default().with_cursor(Some(cursor)));
            }
            anyhow::bail!("Too many MCP tool pages")
        }
        Command::Call {
            tool, arguments, ..
        } => {
            let result = service
                .call_tool(
                    CallToolRequestParams::new(tool.clone())
                        .with_arguments(serde_json::from_str(arguments)?),
                )
                .await?;
            Ok(serde_json::to_value(result)?)
        }
        _ => anyhow::bail!("Expected MCP tools or call"),
    }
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
                        let path = format!("mcp-{}.bin", uuid::Uuid::new_v4());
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
