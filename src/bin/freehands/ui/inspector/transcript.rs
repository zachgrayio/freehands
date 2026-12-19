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
    let mut page = Page::new(format!(
        "Saved context · {} tokens at last response · transcript.json",
        m.context
    ));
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
        let label = format!("{:>3}  {kind}  {}", i + 1, short(&content));
        let mut row = Row::new(label, format!("{content}\n\nRaw item\n{}", pretty(v)));
        row.link = Link::Remove {
            index: i,
            revision,
            paired: v["call_id"].is_string(),
        };
        page.rows.push(row);
    }
    Ok(page)
}
