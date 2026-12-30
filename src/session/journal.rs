//! Append-only display history. The editable model transcript is independent.
use super::{
    Session,
    undo::{Checkpoints, CommandEdits},
};
use crate::shell::ToolMode;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    sync::CancellationToken,
};

use uuid::Uuid;

fn path(dir: &Path, id: Uuid) -> PathBuf {
    dir.join("outputs").join(format!("diff-{id}.patch"))
}

/// Persist a diff patch and its undo checkpoints, then record its reference in the journal.
// Patches can exceed the journal's line limit. Publish the reference only
// after both the one-line summary and the complete patch have been written.
pub async fn record_diff(
    role: &str,
    session: &Session,
    summary: String,
    patch: Arc<String>,
    checkpoints: Checkpoints,
) -> Result<Checkpoints> {
    let id = Uuid::new_v4();
    let path = path(&session.dir, id);
    let saved = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut file = std::io::BufWriter::new(fs::File::create_new(path)?);
        serde_json::to_writer(&mut file, &(summary, &checkpoints))?;
        writeln!(file)?;
        file.write_all(patch.as_bytes())?;
        file.flush()?;
        Ok(checkpoints)
    })
    .await??;
    session.journal(role, &id.to_string()).await?;
    Ok(saved)
}

/// Read a saved diff summary, unified patch, and undo checkpoints by journal UUID.
pub fn read_diff(dir: &Path, id: &str) -> Result<(String, String, Checkpoints)> {
    // Never treat the journal's reference as a path.
    let path = path(dir, Uuid::parse_str(id)?);
    ensure!(path.symlink_metadata()?.is_file(), "Expected a patch file");
    let mut file = BufReader::new(fs::File::open(path)?);
    let mut summary = String::new();
    file.read_line(&mut summary)?;
    let mut patch = String::new();
    file.read_to_string(&mut patch)?;
    ensure!(!patch.is_empty(), "Empty patch");
    let (summary, checkpoints): (String, Option<Checkpoints>) = if summary.starts_with('[') {
        serde_json::from_str(&summary)?
    } else {
        (summary, None)
    };
    Ok((summary, patch, checkpoints.unwrap_or_default()))
}

fn single_line(text: &str) -> impl Iterator<Item = char> + '_ {
    text.split_whitespace()
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
}

/// Compact label for monitors, inspectors and command fallbacks. Keep the
/// fallback format stable so replay can identify it without copying a script.
pub fn tool_title(text: &str) -> impl Iterator<Item = char> + '_ {
    single_line(text).take(120)
}

/// Explicit descriptions have no other copy in the journal. Defer clipping
/// to the renderer. Untitled rows already store the entire command separately.
pub(crate) fn cell_title(description: &str, command: &str) -> String {
    // A verbatim command is still a fallback, not safe tab activity.
    if description.trim().is_empty() || single_line(description).eq(single_line(command)) {
        tool_title(command).collect()
    } else {
        single_line(description).collect()
    }
}

pub(super) const JOURNAL: &str = "journal.jsonl";
pub(super) const MAX_LINE: usize = 32 << 20;

// A JSON byte expands to at most six bytes. Only unusually large rows
// need an exact count before opening the append-only file.
async fn checked<T: Serialize + Send + 'static>(row: T, bytes: usize) -> Result<T> {
    if bytes <= (MAX_LINE - 256) / 6 {
        return Ok(row);
    }
    crate::runtime::cpu(move || {
        let mut size = crate::storage::Size::default();
        serde_json::to_writer(&mut size, &row)?;
        // Include the timestamp added by Session::append and final newline.
        ensure!(size.0 + 32 <= MAX_LINE, "Journal entry too large");
        Ok(row)
    })
    .await?
}

/// Display role stored for each entry in `journal.jsonl`.
#[non_exhaustive]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// User message entry.
    User,
    /// Assistant reply entry.
    Assistant,
    /// Shell tool call and output entry.
    Tool,
    /// Custom display role (e.g. `diff`, `inline_diff`, `rejected`).
    #[serde(untagged)]
    Other(String),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub(crate) enum Entry<Text = String, Images = Vec<String>> {
    User {
        #[serde(default)]
        text: Text,
        #[serde(skip_serializing_if = "Option::is_none")]
        images: Option<Images>,
    },
    Assistant {
        text: Text,
    },
    Tool {
        text: Text,
        #[serde(default)]
        exit: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool: Option<ToolMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<Text>,
        // Legacy tool summaries may have no captured output.
        #[serde(default)]
        output: Text,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edits: Option<CommandEdits>,
    },
}

impl Entry {
    pub(crate) fn decode(line: &str) -> Option<Self> {
        serde_json::from_str(line).ok()
    }
}

// The worker owns the original buffers and serializes a borrowed view.
// Returning T avoids downcasting the enum or copying payloads after a write.
struct Row<T> {
    data: T,
    view: fn(&T) -> Entry<&str, &[String]>,
}

impl<T> Serialize for Row<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (self.view)(&self.data).serialize(serializer)
    }
}

impl Session {
    async fn record<T: Send + 'static>(
        &self,
        data: T,
        view: fn(&T) -> Entry<&str, &[String]>,
    ) -> Result<T> {
        let row = Row { data, view };
        let bytes = match view(&row.data) {
            Entry::User { text, images } => {
                text.len()
                    + images
                        .unwrap_or_default()
                        .iter()
                        .map(|s| s.len() + 3)
                        .sum::<usize>()
            }
            Entry::Assistant { text } => text.len(),
            Entry::Tool {
                text,
                command,
                output,
                edits,
                ..
            } => {
                text.len()
                    + command.unwrap_or_default().len()
                    + output.len()
                    + edits.as_ref().map_or(0, CommandEdits::size)
            }
        };
        Ok(self.append(JOURNAL, checked(row, bytes).await?).await?.data)
    }

    /// Append a text-only entry, including custom display roles.
    pub async fn journal(&self, role: &str, text: &str) -> Result<()> {
        #[derive(Serialize)]
        struct Note {
            role: String,
            text: String,
        }
        let note = Note {
            role: role.into(),
            text: text.into(),
        };
        let bytes = role.len() + text.len();
        self.append(JOURNAL, checked(note, bytes).await?).await?;
        Ok(())
    }

    pub(crate) async fn record_answer(&self, text: String) -> Result<String> {
        self.record(text, |text| Entry::Assistant { text }).await
    }

    pub(crate) async fn record_steer(&self, text: String) -> Result<String> {
        self.record(text, |text| Entry::User { text, images: None })
            .await
    }

    pub(crate) async fn record_user(
        &self,
        text: String,
        images: Vec<String>,
    ) -> Result<(String, Vec<String>)> {
        self.record((text, images), |(text, images)| Entry::User {
            text,
            images: Some(images),
        })
        .await
    }

    pub(crate) async fn record_tool(
        &self,
        text: String,
        tool: ToolMode,
        command: String,
        exit: i32,
        output: String,
        edits: Option<CommandEdits>,
    ) -> Result<(String, String)> {
        let (text, _, _, output, _, _) = self
            .record(
                (text, command, exit, output, edits, tool),
                |(text, command, exit, output, edits, tool)| Entry::Tool {
                    text,
                    tool: Some(*tool),
                    command: Some(command),
                    exit: *exit,
                    output,
                    edits: edits.clone(),
                },
            )
            .await?;
        Ok((text, output))
    }
}

/// Replay just the display text on a blocking worker. Ignore attachments and tool bodies.
pub fn replay_text(
    dir: &Path,
    stop: &CancellationToken,
    mut display: impl FnMut(Role, &str),
) -> Result<()> {
    replay(dir, stop, |role, text, _, _| display(role, text))
}

/// Include recorded tool details for interactive disclosures. Old journals
/// can lack either field, independently of the editable model transcript.
pub fn replay(
    dir: &Path,
    stop: &CancellationToken,
    mut display: impl FnMut(Role, &str, &str, &str),
) -> Result<()> {
    replay_with_tools(dir, stop, |role, text, command, output, _| {
        display(role, text, command, output)
    })
}

/// Only journals predating provider IDs need this compatibility rule.
pub fn legacy_tool(output: &str) -> ToolMode {
    let id = match output.lines().next_back() {
        Some("[new notebook 0]" | "[new notebook 1]" | "[cell 0]" | "[cell 1]") => "ocaml",
        _ => "bash",
    };
    id.parse().unwrap_or_default()
}

/// Replay with each call's original language, independent of the current tool.
pub fn replay_with_tools(
    dir: &Path,
    stop: &CancellationToken,
    mut display: impl FnMut(Role, &str, &str, &str, ToolMode),
) -> Result<()> {
    #[derive(Deserialize)]
    struct Line<'a> {
        tool: Option<ToolMode>,
        role: Role,
        #[serde(default, borrow)]
        text: std::borrow::Cow<'a, str>,
        #[serde(default, borrow)]
        command: std::borrow::Cow<'a, str>,
        #[serde(default, borrow)]
        output: std::borrow::Cow<'a, str>,
    }
    let file = match fs::File::open(dir.join(JOURNAL)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    while !stop.is_cancelled() {
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        ensure!(n <= MAX_LINE, "Journal entry too large");
        if let Ok(row) = serde_json::from_slice::<Line>(&line) {
            let tool = row.tool.unwrap_or_else(|| legacy_tool(&row.output));
            display(row.role, &row.text, &row.command, &row.output, tool);
        }
    }
    Ok(())
}

/// Keep reads asynchronous for consumers that apply backpressure between rows.
pub(crate) async fn lines(
    dir: &Path,
) -> std::io::Result<Option<FramedRead<tokio::fs::File, LinesCodec>>> {
    match tokio::fs::File::open(dir.join(JOURNAL)).await {
        Ok(file) => Ok(Some(FramedRead::new(
            file,
            LinesCodec::new_with_max_length(MAX_LINE),
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
