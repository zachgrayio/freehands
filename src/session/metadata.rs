//! Persisted session settings, usage accounting and pricing estimates.
use super::compaction::{Policy, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[value(name = "self")]
    #[serde(rename = "self")]
    Local,
    Api,
}
impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Local => "self",
            Self::Api => "api",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Meta {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub cwd: PathBuf,
    pub mode: Mode,
    pub model: String,
    pub effort: String,
    pub updated: u64,
    #[serde(default = "crate::now")]
    pub(super) started: u64,
    #[serde(skip)]
    pub(super) models: super::models::Models,
    pub calls: u64,
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub context: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) compaction_usage: Option<Usage>,
    pub cost: f64,
    #[serde(default)]
    pub cost_unknown: bool,
    #[serde(default)]
    pub compaction: Policy,
    // Only a completed, tool-free boundary can be resumed after a crash.
    pub(super) clean: Option<String>,
    #[serde(default)]
    pub(super) clean_context: Option<u64>,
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
    pub(crate) fn meter(&self, window: u64) -> String {
        let cost = if self.cost_unknown {
            "cost unknown".to_owned()
        } else {
            format!("est. ${:.4}", self.cost)
        };
        let elapsed = crate::now().saturating_sub(self.started) as f64 / 60.;
        format!(
            "[harness] turn {} | context {} / {window} tokens | total in {} (cached {}) out {} | {cost} | {elapsed:.1} min elapsed",
            self.calls, self.context, self.input, self.cached, self.output
        )
    }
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
