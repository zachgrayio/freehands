//! Persisted session settings, usage accounting and pricing estimates.
use super::compaction::{Policy, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

/// Conversation memory storage strategy.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Locally managed, editable `transcript.json` with `store: false`.
    #[value(name = "self")]
    #[serde(rename = "self")]
    Local,
    /// Server-managed Responses memory chained via `previous_response_id`.
    Api,
}
impl Mode {
    /// Canonical lowercase CLI/config name for this memory mode.
    pub fn name(self) -> &'static str {
        match self {
            Self::Local => "self",
            Self::Api => "api",
        }
    }
}
/// Persisted session metadata written to `session.json`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Meta {
    /// Canonical UUID identifying the session directory.
    pub id: String,
    /// Source conversation, for display only. No dependency on its files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// Optional user-assigned or derived session title.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Working directory bound to this session.
    pub cwd: PathBuf,
    /// Memory storage mode (`self` or `api`).
    pub mode: Mode,
    /// Active model identifier.
    pub model: String,
    /// Active reasoning effort level.
    pub effort: String,
    /// Last updated timestamp in Unix milliseconds.
    pub updated: u64,
    #[serde(default = "crate::now")]
    pub(super) started: u64,
    #[serde(skip)]
    pub(super) models: super::models::Models,
    /// Cumulative number of completed model calls.
    pub calls: u64,
    /// Cumulative input tokens billed across turns.
    pub input: u64,
    /// Cumulative cached input tokens across turns.
    pub cached: u64,
    /// Cumulative output tokens across turns.
    pub output: u64,
    /// Input token count measured on the latest model response.
    pub context: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) compaction_usage: Option<Usage>,
    // When the prompt cache written by the last request expires, in Unix
    // seconds. The lifetime setting may have changed since then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cache_expires: Option<u64>,
    /// Cumulative estimated cost in USD.
    pub cost: f64,
    /// Set when any call lacked known pricing metadata.
    #[serde(default)]
    pub cost_unknown: bool,
    /// Compaction thresholds and per-model overrides.
    #[serde(default)]
    pub compaction: Policy,
    /// Explicit interactive code mode selection. Independent of API history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_mode: Option<crate::shell::ToolMode>,
    // Only a completed, tool-free boundary can be resumed after a crash.
    pub(super) clean: Option<String>,
    #[serde(default)]
    pub(super) clean_context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) clean_tool: Option<crate::shell::ToolMode>,
}
impl Meta {
    /// Add one response's usage and return its cost when known.
    pub fn account(&mut self, u: &Value) -> Option<f64> {
        let input = u["input_tokens"].as_u64().unwrap_or_default();
        let cached = u["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or_default()
            .min(input);
        let output = u["output_tokens"].as_u64().unwrap_or_default();
        self.calls += 1;
        // Last measured prompt, not lifetime usage or an estimate of the next prompt.
        if u["input_tokens"].is_u64() {
            self.context = input;
        }
        self.input += input;
        self.cached += cached;
        self.output += output;
        let price = self
            .models
            .cost(&self.model, input, cached, output, u)
            .or_else(|| u["cost_usd"].as_f64().filter(|v| *v >= 0.));
        if let Some(total) = price.map(|v| self.cost + v).filter(|v| v.is_finite()) {
            self.cost = total;
            price
        } else {
            self.cost_unknown = true;
            None
        }
    }
    pub(crate) fn window(&self) -> u64 {
        self.known_window().unwrap_or(272_000)
    }
    pub(crate) fn known_window(&self) -> Option<u64> {
        self.models.known_window(&self.model)
    }
    #[cfg(test)]
    pub(crate) fn freeze_elapsed(&mut self) {
        // The meter uses saturating subtraction. Keep elapsed time at zero
        // across independently timed loopback sessions.
        self.started = u64::MAX;
    }
    pub(crate) fn working_budget(&self, window: u64) -> Option<u64> {
        match self.mode {
            Mode::Local => self.context_limits(window).working_budget(),
            Mode::Api => None,
        }
    }
    pub(crate) fn compact_meter(&self) -> String {
        let elapsed = crate::now().saturating_sub(self.started) as f64 / 60.;
        format!(
            "[harness] turn {} | context {} tokens | total in {} (cached {}) out {} | {elapsed:.1} min elapsed",
            self.calls, self.context, self.input, self.cached, self.output
        )
    }
    pub(crate) fn meter(&self, window: u64) -> String {
        let cost = if self.cost_unknown {
            "cost unknown".to_owned()
        } else {
            format!("est. ${:.4}", self.cost)
        };
        let budget = self.working_budget(window);
        let (denominator, unit) = budget.map_or((window, "tokens"), |n| (n, "working tokens"));
        let elapsed = crate::now().saturating_sub(self.started) as f64 / 60.;
        format!(
            "[harness] turn {} | context {} / {denominator} {unit} | total in {} (cached {}) out {} | {cost} | {elapsed:.1} min elapsed",
            self.calls, self.context, self.input, self.cached, self.output
        )
    }
    /// Format a one-line status summary of calls, model, context percentage, and cost.
    pub fn summary(&self, window: u64) -> String {
        let price = if self.cost_unknown {
            String::new()
        } else {
            format!(" · ≈${:.3}", self.cost)
        };
        format!(
            "{} calls · {} · {} · memory={} · {}% context{price}",
            self.calls,
            self.model,
            self.effort,
            self.mode.name(),
            self.context.saturating_mul(100) / window.max(1),
        )
    }
}
