use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, num::NonZeroU64};

/// Context compaction thresholds and retention budgets.
#[non_exhaustive]
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// Enable automatic threshold-based compaction in local mode.
    pub enabled: bool,
    /// Optional fixed token threshold overriding the window-minus-reserve trigger.
    pub threshold_tokens: Option<NonZeroU64>,
    /// Output and overhead headroom subtracted from the model context window.
    pub reserve_tokens: u64,
    /// Approximate token budget of recent history preserved verbatim during compaction.
    pub keep_recent_tokens: u64,
    /// Per-`provider/model` overrides for compaction thresholds and retention.
    pub model_overrides: HashMap<String, Overrides>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_tokens: None,
            reserve_tokens: 16384,
            keep_recent_tokens: 20000,
            model_overrides: HashMap::new(),
        }
    }
}
/// Per-model overrides for [`Policy`] fields.
#[derive(Default, Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Overrides {
    // Absent inherits the global threshold; explicit null uses the window only.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "threshold_override"
    )]
    threshold_tokens: Option<Option<NonZeroU64>>,
    reserve_tokens: Option<u64>,
    keep_recent_tokens: Option<u64>,
}
fn threshold_override<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<NonZeroU64>>, D::Error> {
    Option::deserialize(d).map(Some)
}
impl Policy {
    /// Parse and validate the compaction section of config.json.
    pub fn load(cfg: &Value) -> Result<Self> {
        let Some(value) = cfg.get("compaction") else {
            return Ok(Self::default());
        };
        let policy: Self = Self::deserialize(value).context("Invalid compaction settings")?;
        let valid = |threshold: Option<NonZeroU64>, reserve: u64, keep: u64| {
            threshold.map_or(0, NonZeroU64::get).max(reserve).max(keep) < (1 << 53)
        };
        ensure!(
            valid(
                policy.threshold_tokens,
                policy.reserve_tokens,
                policy.keep_recent_tokens
            ),
            "Compaction budget exceeds JSON safe integer range"
        );
        for (key, budget) in &policy.model_overrides {
            ensure!(
                valid(
                    budget.threshold_tokens.flatten(),
                    budget.reserve_tokens.unwrap_or_default(),
                    budget.keep_recent_tokens.unwrap_or_default()
                ),
                "Invalid compaction budget for {key}"
            );
            ensure!(
                key.split_once('/')
                    .is_some_and(|(p, m)| !p.is_empty() && !m.is_empty()),
                "Expected provider/model for compaction override"
            );
        }
        Ok(policy)
    }
    pub(crate) fn budgets(&self, model: &str, window: u64) -> (Option<u64>, u64) {
        let custom = self
            .model_overrides
            .get(&format!("openai-responses/{model}"))
            .or_else(|| self.model_overrides.get(&format!("openai/{model}")));
        let keep = custom
            .and_then(|b| b.keep_recent_tokens)
            .unwrap_or(self.keep_recent_tokens);
        let reserve = custom
            .and_then(|b| b.reserve_tokens)
            .unwrap_or(self.reserve_tokens);
        let fixed = custom
            .and_then(|b| b.threshold_tokens)
            .unwrap_or(self.threshold_tokens);
        let mut limit = (window != 0).then(|| window.saturating_sub(reserve).max(1));
        if self.enabled
            && let Some(n) = fixed
        {
            limit = Some(limit.unwrap_or(u64::MAX).min(n.get()));
        }
        (limit, keep)
    }
}
