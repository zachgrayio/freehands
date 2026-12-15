//! Servers are read exclusively from user config. rmcp owns JSON-RPC, SSE and child I/O.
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
use serde_json::json;
use std::{path::Path, time::Duration};

#[derive(Subcommand)]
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
            println!("{}", names(home)?.join("\n"));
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
    let cfg = config(home)?;
    let spec = &cfg["mcp_servers"][name];
    ensure!(spec.is_object(), "Unknown server {name}");
    tokio::time::timeout(Duration::from_secs(110), async {
        let service = if let Some(url) = spec["url"].as_str() {
            let mut headers = std::collections::HashMap::new();
            if let Some(h) = spec["headers"].as_object() {
                for (k, v) in h {
                    headers.insert(
                        k.parse()?,
                        expand(v.as_str().context("Header value must be a string")?)?.parse()?,
                    );
                }
            }
            let conf = StreamableHttpClientTransportConfig::with_uri(expand(url)?)
                .custom_headers(headers)
                .max_sse_event_size(10 << 20)
                .max_json_response_size(10 << 20)
                .max_error_response_size(8192);
            let http = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            ().serve(StreamableHttpClientTransport::with_client(http, conf))
                .await?
        } else {
            let mut cmd = tokio::process::Command::new(which::which(expand(
                spec["command"].as_str().context("Missing command")?,
            )?)?);
            cmd.env_remove("OPENAI_API_KEY");
            if let Some(args) = spec["args"].as_array() {
                for a in args {
                    cmd.arg(expand(a.as_str().context("Expected string argument")?)?);
                }
            }
            if let Some(vars) = spec["env"].as_object() {
                for (k, v) in vars {
                    cmd.env(k, expand(v.as_str().context("Expected string value")?)?);
                }
            }
            let (process, _) = TokioChildProcess::builder(cmd)
                .stderr(std::process::Stdio::null())
                .max_line_length(10 << 20)
                .spawn()?;
            ().serve(process).await?
        };
        match cmd {
            Command::Tools { tool, .. } => {
                for t in service.list_all_tools().await? {
                    if tool.as_deref().is_none_or(|name| name == t.name) {
                        println!("{}", serde_json::to_string_pretty(&t)?);
                    }
                }
            }
            Command::Call {
                tool, arguments, ..
            } => {
                let result = service
                    .call_tool(
                        CallToolRequestParams::new(tool)
                            .with_arguments(serde_json::from_str(&arguments)?),
                    )
                    .await?;
                let mut data = serde_json::to_value(result)?;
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
        service.cancel().await?;
        Ok(())
    })
    .await
    .context("MCP command deadline exceeded")?
}
