//! Name reservations and child-side routing for the editor MCP bridge. Reserved names must not fall back
//! to user-configured servers when an editor disconnects.
use super::Command;
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_util::codec::{Framed, LinesCodec};

const RESERVED: &str = "acp_names.json";

type Names = BTreeSet<String>;
fn reserved(dir: &Path) -> Result<Names> {
    let path = dir.join(RESERVED);
    if !path.try_exists()? {
        return Ok(Names::new());
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

/// Reserve the union of old and current bindings, including on resume.
/// The caller must advertise the editor bridge if any name is reserved.
pub(crate) fn reserve_names(dir: &Path, names: impl Iterator<Item = String>) -> Result<bool> {
    let mut known = reserved(dir)?;
    known.extend(names);
    if known.is_empty() {
        return Ok(false);
    }
    crate::atomic(&dir.join(RESERVED), &known)?;
    Ok(true)
}

pub(super) fn names() -> Result<Option<(Names, Names)>> {
    let Some(dir) =
        std::env::var_os("FREEHANDS_SESSION").or_else(|| std::env::var_os("ASSISTANT_SESSION"))
    else {
        return Ok(None);
    };
    let reserved = reserved(Path::new(&dir))?;
    let active = std::env::var(crate::shell::MCP_BRIDGE)
        .ok()
        .and_then(|s| {
            s.split(':')
                .nth(2)
                .map(|list| list.split(',').map(String::from).collect())
        })
        .unwrap_or_default();
    Ok(Some((reserved, active)))
}

pub(super) async fn forward(name: &str, cmd: &Command) -> Result<Option<Value>> {
    let Some((reserved, active)) = names()? else {
        return Ok(None);
    };
    if !active.contains(name) {
        ensure!(!reserved.contains(name), "Editor MCP server disconnected");
        return Ok(None);
    }
    let endpoint = std::env::var(crate::shell::MCP_BRIDGE)?;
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
        let result: std::result::Result<Value, String> = serde_json::from_str(&reply)?;
        Ok(Some(result.map_err(anyhow::Error::msg)?))
    })
    .await?
}
