//! Diagnostic telemetry is separate from replayable conversation history.
use super::{Mode, Session};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

const EVENTS: &str = "events.jsonl";

/// Built-in telemetry. Keep provider usage opaque so new billing fields survive.
#[non_exhaustive]
#[derive(Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum LogEvent {
    /// Managed jobs failed to settle after the turn.
    JobCleanupFailed {
        /// Cleanup error chain.
        error: String,
    },
    /// Active turn stopped early due to cancellation or error.
    TurnInterrupted {
        /// Human-readable error or interruption reason.
        error: String,
    },
    /// Steering input accepted and recorded during a turn.
    SteeredMessage {
        /// Steered user message text.
        text: String,
    },
    /// ChatGPT OAuth credential rotation occurred.
    AuthRefresh {
        /// Reason tag identifying the rotation trigger.
        reason: &'static str,
    },
    /// Model request returned an HTTP or transport error.
    ApiError {
        /// HTTP status code if available.
        status: Option<u16>,
        /// Error message returned by the transport or provider.
        error: String,
    },
    /// Completed model response telemetry.
    ApiResponse {
        /// Provider response identifier.
        id: String,
        /// Model name requested.
        model: String,
        /// Reasoning effort requested.
        effort: String,
        /// Session memory mode.
        mode: Mode,
        /// Number of tool calls emitted in the response.
        tool_calls: usize,
        /// Whether connection-local incremental continuation was used.
        incremental: bool,
        /// Encoded request payload bytes for the first segment.
        request_bytes: usize,
        /// Seconds to first streamed delta, if measured.
        ttft_s: Option<f32>,
        /// Total wall-clock request duration in seconds.
        duration_s: f32,
        /// Raw provider usage JSON object.
        usage: Value,
        /// Estimated cost in USD if known.
        cost_usd: Option<f64>,
        /// Whether server-side compaction occurred on this response.
        server_compacted: bool,
    },
    /// Completed tool invocation telemetry.
    ToolCall {
        /// Executing provider, never the host selection `auto`.
        provider: crate::shell::ToolMode,
        /// Requested worker action or host-only help.
        action: crate::shell::CellAction,
        /// Command executed.
        command: String,
        /// Process exit code (or synthetic timeout/error code).
        exit_code: i32,
        /// Path to the captured full output file.
        output_file: PathBuf,
        /// Wall-clock execution time in seconds.
        duration_s: f32,
    },
    /// Local transcript rolled back after provider rejection.
    TranscriptRecover {},
    /// Old tool outputs were shortened after the prompt cache expired.
    ContextTrim {
        /// Path to the full text of every shortened output.
        archive: PathBuf,
        /// Number of shortened outputs.
        outputs: usize,
        /// Estimated tokens removed.
        estimated_tokens_removed: u64,
        /// Seconds since the prompt cache expired.
        expired_s: u64,
    },
    /// Local compaction started summarizing older history.
    CompactionStart {
        /// Trigger reason (`threshold`, `overflow`, or `fallback`).
        reason: &'static str,
        /// Estimated token count prior to compaction.
        tokens_before: u64,
    },
    /// Usage telemetry for an isolated compaction summary call.
    CompactionUsage {
        /// Encoded summary request bytes.
        request_bytes: usize,
        /// Model used for summarization.
        model: String,
        /// Raw provider usage JSON object.
        usage: Value,
        /// Estimated cost in USD if known.
        cost_usd: Option<f64>,
        /// Wall-clock duration in seconds.
        duration_s: f32,
    },
    /// Local compaction completed and archived the previous transcript.
    Compaction {
        /// Path to the archived pre-compaction transcript.
        archive: PathBuf,
        /// Trigger reason.
        reason: &'static str,
        /// Estimated token count prior to compaction.
        tokens_before: u64,
        /// Estimated token count after compaction.
        estimated_tokens_after: u64,
    },
    /// Local compaction failed and left the transcript unchanged.
    CompactionFailed {
        /// Trigger reason.
        reason: &'static str,
        /// Error description.
        error: String,
    },
    /// Interactive slash command invoked by the user.
    SlashCommand {
        /// Command name without leading `/`.
        name: String,
        /// Trimmed command argument string.
        args: String,
    },
}

impl Session {
    /// Append a typed telemetry event to `events.jsonl`.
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
