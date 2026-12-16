//! Shared MCP service connections and bounded tool calls.
use super::Command;
use anyhow::{Context, Result, ensure};
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::Value;
use std::{path::Path, time::Duration};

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
        let mut process = crate::shell::command(path);
        let cmd = process.command_mut();
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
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
            TokioChildProcess::builder(process)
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
                let (values, bytes) = crate::runtime::cpu(move || -> Result<_> {
                    let mut size = crate::storage::Size::default();
                    serde_json::to_writer(&mut size, &page.tools)?;
                    let bytes = size.0;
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
