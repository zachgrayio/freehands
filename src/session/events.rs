//! Diagnostic telemetry is separate from replayable conversation history.
use super::{Mode, Session};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

const EVENTS: &str = "events.jsonl";

/// Built-in telemetry. Keep provider usage opaque so new billing fields survive.
#[derive(Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum LogEvent {
    TurnInterrupted {
        error: String,
    },
    SteeredMessage {
        text: String,
    },
    AuthRefresh {
        reason: &'static str,
    },
    ApiError {
        status: Option<u16>,
        error: String,
    },
    ApiResponse {
        id: String,
        model: String,
        effort: String,
        mode: Mode,
        tool_calls: usize,
        incremental: bool,
        request_bytes: usize,
        ttft_s: Option<f32>,
        duration_s: f32,
        usage: Value,
        cost_usd: Option<f64>,
        server_compacted: bool,
    },
    ToolCall {
        command: String,
        exit_code: i32,
        output_file: PathBuf,
        duration_s: f32,
    },
    TranscriptRecover {},
    CompactionStart {
        reason: &'static str,
        tokens_before: u64,
    },
    CompactionUsage {
        request_bytes: usize,
        model: String,
        usage: Value,
        cost_usd: Option<f64>,
        duration_s: f32,
    },
    Compaction {
        archive: PathBuf,
        reason: &'static str,
        tokens_before: u64,
        estimated_tokens_after: u64,
    },
    CompactionFailed {
        reason: &'static str,
        error: String,
    },
    SlashCommand {
        name: String,
        args: String,
    },
}

impl Session {
    pub async fn log_event(&self, event: LogEvent) -> Result<()> {
        self.append(EVENTS, event).await?;
        Ok(())
    }

    /// Extension point for callers with their own event schemas.
    pub async fn log(&self, kind: &str, data: Value) -> Result<()> {
        #[derive(Serialize)]
        struct Custom {
            kind: String,
            data: Value,
        }
        self.append(
            EVENTS,
            Custom {
                kind: kind.into(),
                data,
            },
        )
        .await?;
        Ok(())
    }
}
