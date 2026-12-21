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
    /// Installed code mode. Defaults to the highest-priority bundled provider.
    pub tool: Option<ToolMode>,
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
