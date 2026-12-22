//! The file-backed startup options. CLI and environment overrides are not persisted.
use anyhow::{Result, ensure};
use freehands::shell::ToolMode;
use schemars::JsonSchema;
use serde::Deserialize;

pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
const MAX_WAIT: u64 = 60000;
pub fn check_wait(wait: u64) -> Result<()> {
    ensure!(wait <= MAX_WAIT, "Peer wait must be 0..={MAX_WAIT} ms");
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
pub struct Launch {
    /// Default code mode for new sessions. Use /code NAME to override it in one session.
    pub tool: Option<ToolMode>,
    /// Trusted provider IDs for auto. When omitted, use bundled providers only.
    #[serde(rename = "auto_providers")]
    pub _auto_providers: Option<Vec<ToolMode>>,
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
                .map_or_else(ToolMode::preferred, Ok)?,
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
