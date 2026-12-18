//! Exact model IDs only. A new variant need not share its family's rates or limits.
use super::Meta;
use anyhow::{Context, Result, ensure};
use async_openai::types::responses::{ReasoningContext, Verbosity};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, num::NonZeroU64, sync::LazyLock};

// No runtime dependency on the source tree. A missing optional request field
// also means we don't know whether this model supports it.
static CATALOG: LazyLock<HashMap<String, Model>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("models.json")).expect("valid bundled model catalog")
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    context_window: Option<NonZeroU64>,
    max_input_tokens: Option<NonZeroU64>,
    verbosity: Option<Verbosity>,
    reasoning_context: Option<ReasoningContext>,
    pricing_per_million: Option<Rates>,
    long_context: Option<LongContext>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongContext {
    above_input_tokens: NonZeroU64,
    pricing_per_million: Rates,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Models {
    context_window: Option<NonZeroU64>,
    pricing_per_token: Option<Rates>,
    verbosity: Option<VerbosityPreference>,
    reasoning_context: Option<ReasoningContext>,
    model_overrides: HashMap<String, Override>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    context_window: Option<NonZeroU64>,
    pricing_per_token: Option<Rates>,
    verbosity: Option<VerbosityPreference>,
    reasoning_context: Option<ReasoningContext>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum VerbosityPreference {
    #[serde(alias = "auto")]
    Provider,
    Low,
    Medium,
    High,
}

impl Meta {
    // Explicit per-ID settings also allow opting in a compatible custom model.
    // Global preferences apply only where the catalog advertises support.
    pub(crate) fn verbosity(&self) -> Option<Verbosity> {
        let default = CATALOG.get(&self.model).and_then(|m| m.verbosity.as_ref());
        match self
            .models
            .model_overrides
            .get(&self.model)
            .and_then(|m| m.verbosity)
            .or(self.models.verbosity.filter(|_| default.is_some()))
        {
            Some(VerbosityPreference::Provider) => None,
            Some(VerbosityPreference::Low) => Some(Verbosity::Low),
            Some(VerbosityPreference::Medium) => Some(Verbosity::Medium),
            Some(VerbosityPreference::High) => Some(Verbosity::High),
            None => default.cloned(),
        }
    }

    pub(crate) fn reasoning_context(&self) -> Option<ReasoningContext> {
        let default = CATALOG
            .get(&self.model)
            .and_then(|m| m.reasoning_context.as_ref());
        self.models
            .model_overrides
            .get(&self.model)
            .and_then(|m| m.reasoning_context.as_ref())
            .or_else(|| default.and(self.models.reasoning_context.as_ref()))
            .or(default)
            .filter(|v| **v != ReasoningContext::Auto)
            .cloned()
    }

    // Total context includes generated tokens. Never wait for an input larger
    // than the endpoint accepts before asking for compaction.
    pub(crate) fn compaction_budgets(&self, window: u64) -> (Option<u64>, u64) {
        let (threshold, keep) = self.compaction.budgets(&self.model, window);
        let max_input = CATALOG.get(&self.model).and_then(|m| m.max_input_tokens);
        (
            threshold.map(|n| max_input.map_or(n, |cap| n.min(cap.get()))),
            keep,
        )
    }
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
    fn valid(self) -> bool {
        [
            self.input,
            self.cached_input,
            self.cache_write.unwrap_or(self.input),
            self.output,
        ]
        .into_iter()
        .all(|v| v.is_finite() && v >= 0.)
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
            ensure!(r.valid(), "Expected nonnegative USD per token");
        }
        Ok(models)
    }

    pub(super) fn known_window(&self, model: &str) -> Option<u64> {
        self.model_overrides
            .get(model)
            .and_then(|v| v.context_window)
            .or(self.context_window)
            .or_else(|| CATALOG.get(model)?.context_window)
            .map(NonZeroU64::get)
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
        let custom = self
            .model_overrides
            .get(model)
            .and_then(|v| v.pricing_per_token)
            .or(self.pricing_per_token);
        let (rates, unit) = if let Some(rates) = custom {
            (rates, 1.)
        } else {
            let m = CATALOG.get(model)?;
            // The long rate applies to the entire request, not just the excess.
            let rates = m
                .long_context
                .as_ref()
                .filter(|t| input > t.above_input_tokens.get())
                .map(|t| t.pricing_per_million)
                .or(m.pricing_per_million)?;
            (rates, 1e6)
        };
        let write = usage["input_tokens_details"]["cache_write_tokens"]
            .as_u64()
            .unwrap_or_default()
            .min(input - cached);
        Some(
            ((input - cached - write) as f64 * rates.input
                + cached as f64 * rates.cached_input
                + write as f64 * rates.cache_write.unwrap_or(rates.input)
                + output as f64 * rates.output)
                / unit,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_entries_are_consistent() {
        for (id, m) in CATALOG.iter() {
            assert!(!id.is_empty() && id.trim() == id);
            if let Some(cap) = m.max_input_tokens {
                assert!(m.context_window.is_some_and(|window| cap <= window), "{id}");
            }
            if let Some(r) = m.pricing_per_million {
                assert!(r.valid(), "{id}");
            }
            if let Some(tier) = &m.long_context {
                assert!(
                    m.pricing_per_million.is_some() && tier.pricing_per_million.valid(),
                    "{id}"
                );
            }
        }
    }
}
