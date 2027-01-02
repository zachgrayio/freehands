//! The file-backed startup options. CLI and environment overrides are not persisted.
use anyhow::{Result, ensure};
use freehands::shell::ToolMode;
use schemars::JsonSchema;
use serde::Deserialize;

pub fn parse_providers(list: &str) -> Result<Vec<ToolMode>> {
    list.split(',')
        .map(|id| {
            let id = id.trim();
            ensure!(
                !id.is_empty(),
                "--auto-providers requires a comma-separated list of provider IDs"
            );
            id.parse().map_err(anyhow::Error::msg)
        })
        .collect()
}

pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
const MAX_WAIT: u64 = 60000;
pub fn check_wait(wait: u64) -> Result<()> {
    ensure!(wait <= MAX_WAIT, "Peer wait must be 0..={MAX_WAIT} ms");
    Ok(())
}

impl Launch {
    pub fn check_retries(&self) -> Result<()> {
        ensure!(
            self.model_retries.is_none_or(|n| n <= 10000),
            "model_retries must be 0..=10000"
        );
        ensure!(
            self.model_retry_delay_ms
                .is_none_or(|n| (1..=3600000).contains(&n)),
            "model_retry_delay_ms must be 1..=3600000"
        );
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct Launch {
    /// Code mode for new sessions. Auto lets the agent choose per call.
    #[schemars(extend("default" = "auto"))]
    pub tool: Option<ToolMode>,
    /// Auto tabs in order. Reset for bundled providers only. Enable only trusted workers.
    #[schemars(extend("minItems" = 1, "uniqueItems" = true))]
    pub auto_providers: Option<Vec<ToolMode>>,
    /// Concurrent independent reads. Automatic: 4 with inspect support, otherwise 1.
    #[schemars(range(min = 1))]
    pub parallel_reads: Option<std::num::NonZeroUsize>,
    /// Default model ID for new sessions.
    pub openai_model: Option<String>,
    /// Reasoning effort for new sessions. Defaults to medium.
    #[schemars(extend("enum" = EFFORTS))]
    pub reasoning_effort: Option<String>,
    /// Offer the write-intent field to workspace sessions. Defaults to true.
    pub advertise_editing: Option<bool>,
    /// Maximum peer reservation wait in milliseconds. Defaults to 5000.
    #[schemars(range(max = MAX_WAIT))]
    pub peer_claim_wait_ms: Option<u64>,
    /// Connection retries per model request. Defaults to 100. Zero disables reconnects. Restart to apply.
    #[schemars(range(max = 10000))]
    pub model_retries: Option<u32>,
    /// Delay between model connection attempts in milliseconds. Defaults to 5000. Restart to apply.
    #[schemars(range(min = 1, max = 3600000))]
    pub model_retry_delay_ms: Option<u64>,
}

/// Explicit launch flags always outrank file defaults. Keep these separate
/// from the live selection so opening a second session never inherits the first.
#[derive(Clone, Copy, Default)]
pub(crate) struct CodeOptions {
    pub tool: Option<ToolMode>,
    pub reads: Option<std::num::NonZeroUsize>,
}
impl CodeOptions {
    pub async fn resolve(
        self,
        home: &std::path::Path,
        session: Option<ToolMode>,
    ) -> Result<(ToolMode, usize)> {
        let cfg = freehands::config(home)?;
        let mode = match self.tool.or(session) {
            Some(mode) => mode,
            None => serde_json::from_value::<Option<ToolMode>>(cfg["tool"].clone())?
                .unwrap_or_else(ToolMode::auto),
        };
        let reads = match self.reads {
            Some(n) => Some(n),
            None => serde_json::from_value(cfg["parallel_reads"].clone())?,
        };
        if !mode.is_auto() {
            mode.register(home).await?;
        }
        Ok((mode, Self::limit(mode, reads)))
    }
    pub fn limit(mode: ToolMode, reads: Option<std::num::NonZeroUsize>) -> usize {
        reads.map_or_else(
            || mode.default_parallel_reads(),
            std::num::NonZeroUsize::get,
        )
    }
}
