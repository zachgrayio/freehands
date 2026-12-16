//! Persisted session settings, usage accounting and pricing estimates.
use super::compaction::Policy;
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
    pub cwd: PathBuf,
    pub mode: Mode,
    pub model: String,
    pub effort: String,
    pub updated: u64,
    pub calls: u64,
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub context: u64,
    #[serde(skip)]
    pub(super) measured: bool,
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
    pub fn account(&mut self, u: &Value) {
        let input = u["input_tokens"].as_u64().unwrap_or_default();
        let cached = u["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or_default()
            .min(input);
        let output = u["output_tokens"].as_u64().unwrap_or_default();
        self.calls += 1;
        // Last measured prompt, not lifetime usage or an estimate of the next prompt.
        self.measured = u["input_tokens"].is_u64();
        if self.measured {
            self.context = input;
        }
        self.input += input;
        self.cached += cached;
        self.output += output;
        // Estimates per million tokens, not billing data. Match specific prefixes first.
        let Some((a, b, c)) = [
            ("gpt-6", (2.5, 0.25, 15.0)),
            ("gpt-5-mini", (0.25, 0.025, 2.0)),
            ("gpt-5-nano", (0.05, 0.005, 0.4)),
            ("gpt-5", (1.25, 0.125, 10.0)),
            ("gpt-4.1-mini", (0.4, 0.1, 1.6)),
            ("gpt-4.1", (2.0, 0.5, 8.0)),
            ("o4-mini", (1.1, 0.275, 4.4)),
            ("o3", (2.0, 0.5, 8.0)),
        ]
        .into_iter()
        .find_map(|(prefix, rate)| self.model.starts_with(prefix).then_some(rate)) else {
            self.cost_unknown = true;
            return;
        };
        self.cost += ((input - cached) as f64 * a + cached as f64 * b + output as f64 * c) / 1e6;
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
            100 * self.context / window.max(1),
        )
    }
}
