//! Local, saved transcript items. The rendered prompt prefix is read-only.
use super::{Link, Page, Row};
use anyhow::{Context, Result};
use freehands::session::{Meta, Mode, journal};
use serde_json::Value;
use std::{fs, path::Path};
pub(super) fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
pub(super) fn short(s: &str) -> String {
    journal::tool_title(s).collect()
}
pub(super) fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}
pub(super) fn context(dir: &Path, m: &Meta, prefix: String) -> Result<Page> {
    use sha2::{Digest, Sha256};
    if m.mode == Mode::Api {
        return Ok(Page::new(format!(
            "Server-managed history · {} input tokens · no editable transcript",
            m.context
        )));
    }
    let mut page = Page::new("Context".into());
    page.rows.push(Row::new("Instructions · read only", prefix));
    let file = dir.join("transcript.json");
    if !file.try_exists()? {
        return Ok(page);
    }
    anyhow::ensure!(
        file.symlink_metadata()?.is_file(),
        "Expected regular transcript.json"
    );
    let bytes = fs::read(file)?;
    let revision = Sha256::digest(&bytes).into();
    let doc: Value = serde_json::from_slice(&bytes)?;
    let items = doc
        .as_array()
        .or_else(|| doc["items"].as_array())
        .context("Expected transcript items")?;
    for (i, v) in items.iter().enumerate() {
        let kind = if v["role"].is_string() {
            text(v, "role")
        } else {
            text(v, "type")
        };
        let content = if let Some(parts) = v["content"].as_array() {
            parts
                .iter()
                .map(|p| text(p, "text"))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            ["content", "arguments", "output", "name"]
                .iter()
                .find_map(|k| v[*k].as_str())
                .unwrap_or_default()
                .into()
        };
        let name = text(v, "name");
        let args = v["arguments"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        let command = args
            .as_ref()
            .and_then(|a| a["code"].as_str().or_else(|| a["command"].as_str()));
        let preview = args
            .as_ref()
            .and_then(|a| a["description"].as_str())
            .or(command)
            .unwrap_or(&content);
        let label = format!(
            "{:>3}  {}  {}",
            i + 1,
            if name.is_empty() { kind } else { name },
            short(preview)
        );
        let mut row = if let (Some(command), Some(arguments)) = (command, args.as_ref()) {
            let desc = text(arguments, "description");
            let body = if desc.is_empty() {
                command.into()
            } else {
                format!("{desc}\n\n{command}")
            };
            Row::new(label, body).code(command, language(name, command))
        } else if let Some(value) = args
            .or_else(|| serde_json::from_str::<Value>(&content).ok())
            .filter(|v| v.is_array() || v.is_object())
        {
            Row::json(label, pretty(&value))
        } else {
            Row::new(label, content)
        };
        row.record(v);
        row.link = Link::Remove {
            index: i,
            revision,
            paired: v["call_id"].is_string(),
        };
        page.rows.push(row);
    }
    Ok(page)
}

pub(super) fn language(name: &str, command: &str) -> &'static str {
    if name == "ocaml" || command.trim_end().ends_with(";;") {
        "ml"
    } else {
        "sh"
    }
}
