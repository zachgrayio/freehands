//! Exact model IDs only. A new variant need not share its family's rates or limits.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, num::NonZeroU64};

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Models {
    context_window: Option<NonZeroU64>,
    pricing_per_token: Option<Rates>,
    model_overrides: HashMap<String, Override>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    context_window: Option<NonZeroU64>,
    pricing_per_token: Option<Rates>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rates {
    input: f64,
    cached_input: f64,
    cache_write: Option<f64>,
    output: f64,
}
impl Rates {
    fn million(input: f64, cached: f64, write: f64, output: f64) -> Self {
        Self {
            input: input / 1e6,
            cached_input: cached / 1e6,
            cache_write: Some(write / 1e6),
            output: output / 1e6,
        }
    }
}
impl Models {
    pub(super) fn load(cfg: &Value) -> Result<Self> {
        let models = Self::deserialize(cfg).context("Invalid model settings")?;
        for r in models.pricing_per_token.iter().chain(
            models
                .model_overrides
                .values()
                .filter_map(|v| v.pricing_per_token.as_ref()),
        ) {
            ensure!(
                [
                    r.input,
                    r.cached_input,
                    r.cache_write.unwrap_or(r.input),
                    r.output
                ]
                .into_iter()
                .all(|v| v.is_finite() && v >= 0.),
                "Expected nonnegative USD per token"
            );
        }
        Ok(models)
    }

    pub(super) fn known_window(&self, model: &str) -> Option<u64> {
        self.model_overrides
            .get(model)
            .and_then(|v| v.context_window)
            .or(self.context_window)
            .map(NonZeroU64::get)
            .or(match model {
                // Freehand e1ba24d: session.CONTEXT_WINDOWS and offline model metadata.
                "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-terra" => Some(1_050_000),
                "gpt-6.1-sol" => Some(500_000),
                "gpt-6-astra" | "gpt-6-sol" | "gpt-6-luna" | "gpt-5.6-sol" | "gpt-5.6-terra"
                | "gpt-5.6-luna" => Some(272_000),
                "gpt-5" | "gpt-5-nano" => Some(400_000),
                "gpt-5-mini" | "o3" | "o4-mini" => Some(200_000),
                "gpt-4.1" | "gpt-4.1-mini" => Some(1_000_000),
                _ => None,
            })
    }

    pub(super) fn cost(
        &self,
        model: &str,
        input: u64,
        cached: u64,
        output: u64,
        usage: &Value,
    ) -> Option<f64> {
        // Missing usage is not evidence of a free call.
        if !usage["input_tokens"].is_u64() || !usage["output_tokens"].is_u64() {
            return None;
        }
        let rates = self
            .model_overrides
            .get(model)
            .and_then(|v| v.pricing_per_token)
            .or(self.pricing_per_token)
            .or_else(|| rates(model, input))?;
        let write = usage["input_tokens_details"]["cache_write_tokens"]
            .as_u64()
            .unwrap_or_default()
            .min(input - cached);
        Some(
            (input - cached - write) as f64 * rates.input
                + cached as f64 * rates.cached_input
                + write as f64 * rates.cache_write.unwrap_or(rates.input)
                + output as f64 * rates.output,
        )
    }
}

// USD per million tokens: input, cached, cache write, output. Freehand e1ba24d
// runtime/agent.py PRICING charges the whole request at the long rate above 272k.
fn rates(model: &str, input: u64) -> Option<Rates> {
    let long = input > 272_000;
    let (plain, cached, write, output) = match (model, long) {
        // Standard tier, short cache writes (developers.openai.com/api/docs/pricing).
        ("gpt-6.3-astra" | "gpt-6.2-astra", false) => (8., 0.4, 10., 40.),
        ("gpt-6.3-astra" | "gpt-6.2-astra", true) => (16., 0.8, 20., 60.),
        ("gpt-6.2-sol" | "gpt-6.1-sol", false) => (2., 0.1, 2.5, 10.),
        ("gpt-6.2-sol" | "gpt-6.1-sol", true) => (4., 0.2, 5., 15.),
        ("gpt-6.1-terra", false) => (1., 0.05, 1.25, 5.),
        ("gpt-6.1-terra", true) => (2., 0.1, 2.5, 7.5),
        ("gpt-6-astra", false) => (10., 1., 12.5, 50.),
        ("gpt-6-astra", true) => (20., 2., 25., 75.),
        ("gpt-6-sol", false) => (2., 0.2, 2.5, 10.),
        ("gpt-6-sol", true) => (4., 0.4, 5., 15.),
        ("gpt-6-luna", false) => (0.1, 0.01, 0.125, 0.5),
        ("gpt-6-luna", true) => (0.2, 0.02, 0.25, 0.75),
        ("gpt-5.6-sol", false) => (4., 0.4, 5., 20.),
        ("gpt-5.6-sol", true) => (8., 0.8, 10., 30.),
        ("gpt-5.6-terra", false) => (2., 0.2, 2.5, 12.),
        ("gpt-5.6-terra", true) => (4., 0.4, 5., 18.),
        ("gpt-5.6-luna", false) => (0.2, 0.02, 0.25, 1.2),
        ("gpt-5.6-luna", true) => (0.4, 0.04, 0.5, 1.8),
        // Existing flat estimates, restricted to the exact legacy IDs.
        ("gpt-5-mini", _) => (0.25, 0.025, 0.25, 2.),
        ("gpt-5-nano", _) => (0.05, 0.005, 0.05, 0.4),
        ("gpt-5", _) => (1.25, 0.125, 1.25, 10.),
        ("gpt-4.1-mini", _) => (0.4, 0.1, 0.4, 1.6),
        ("gpt-4.1" | "o3", _) => (2., 0.5, 2., 8.),
        ("o4-mini", _) => (1.1, 0.275, 1.1, 4.4),
        _ => return None,
    };
    Some(Rates::million(plain, cached, write, output))
}
