//! Exact model IDs only. A new variant need not share its family's rates or limits.
use super::Meta;
use anyhow::{Context, Result, ensure};
use async_openai::types::responses::{ReasoningContext, Verbosity};
use serde::{Deserialize, Serialize};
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
    working_context_window: Option<NonZeroU64>,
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

/// Global and exact-model settings read from config.json.
#[derive(Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct Models {
    context_window: Option<NonZeroU64>,
    pricing_per_token: Option<Rates>,
    verbosity: Option<VerbosityPreference>,
    #[schemars(default, schema_with = "reasoning_schema")]
    reasoning_context: Option<ReasoningContext>,
    #[serde(default)]
    #[schemars(default = "empty_overrides")]
    model_overrides: HashMap<String, Override>,
}

#[derive(Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Override {
    working_context_window: Option<u64>,
    auto_compact_tokens: Option<NonZeroU64>,
    context_window: Option<NonZeroU64>,
    pricing_per_token: Option<Rates>,
    verbosity: Option<VerbosityPreference>,
    #[schemars(default, schema_with = "reasoning_schema")]
    reasoning_context: Option<ReasoningContext>,
    prompt_cache_ttl: Option<CacheTtl>,
}

fn empty_overrides() -> Value {
    serde_json::json!({})
}

// The provider enum is external and does not implement JsonSchema.
fn reasoning_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    use ReasoningContext::{AllTurns, Auto, CurrentTurn};
    schemars::json_schema!({"type": ["string", "null"], "enum": [Auto, CurrentTurn, AllTurns, null]})
}

#[derive(Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum VerbosityPreference {
    #[serde(alias = "auto")]
    Provider,
    Low,
    Medium,
    High,
}

/// How long the provider should keep a cached prompt. Longer entries cost more to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub(crate) enum CacheTtl {
    /// Send nothing and leave caching to the endpoint.
    #[serde(rename = "provider")]
    Provider,
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
}

impl Meta {
    pub(crate) fn model_choices(&self) -> Vec<&str> {
        let mut ids = CATALOG
            .keys()
            .chain(self.models.model_overrides.keys())
            .map(String::as_str)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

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

    // No global setting: lifetimes and write prices differ between providers.
    pub(crate) fn prompt_cache_ttl(&self) -> Option<CacheTtl> {
        self.limits()
            .and_then(|m| m.prompt_cache_ttl)
            .filter(|v| *v != CacheTtl::Provider)
    }

    fn limits(&self) -> Option<&Override> {
        self.models.model_overrides.get(&self.model)
    }

    pub(crate) fn proactive(&self) -> bool {
        self.compaction.enabled
            || self
                .limits()
                .is_some_and(|o| o.auto_compact_tokens.is_some())
    }

    fn default_budget(&self, window: u64) -> (Option<u64>, u64) {
        let (threshold, keep) = self.compaction.budgets(&self.model, window);
        let max_input = CATALOG.get(&self.model).and_then(|m| m.max_input_tokens);
        (
            threshold.map(|n| max_input.map_or(n, |cap| n.min(cap.get()))),
            keep,
        )
    }

    /// Exact-ID context preferences. The working budget does not change the physical window.
    pub fn context_limits(&self, window: u64) -> ContextLimits {
        let spec = CATALOG.get(&self.model);
        let (limit, keep) = self.default_budget(window);
        ContextLimits {
            working: self.limits().and_then(|o| o.working_context_window),
            auto: self
                .limits()
                .and_then(|o| o.auto_compact_tokens)
                .map(NonZeroU64::get),
            max_input: spec.and_then(|m| m.max_input_tokens).map(NonZeroU64::get),
            default_budget: spec
                .and_then(|m| m.working_context_window)
                .map(NonZeroU64::get),
            price_break: spec
                .and_then(|m| m.long_context.as_ref())
                .map(|t| t.above_input_tokens.get()),
            limit: limit.unwrap_or(window),
            keep,
        }
    }

    /// Commit just these two fields, preserving concurrent edits to other settings.
    pub fn save_context_limits(
        &mut self,
        home: &std::path::Path,
        window: u64,
        working: Option<u64>,
        auto: Option<u64>,
    ) -> Result<()> {
        let limits = self.context_limits(window);
        if let Some(n) = auto {
            ensure!(
                n > limits.keep && n <= limits.limit,
                "Auto must exceed {} and be at most {}",
                limits.keep,
                limits.limit
            );
        }
        if let Some(n) = working {
            ensure!(
                n == 0 || n < auto.unwrap_or(limits.limit),
                "Budget must be below auto compaction"
            );
        }
        let _guard =
            super::SessionLock(crate::lock(&home.join("config.lock"))?, Default::default());
        let mut data = crate::config(home)?;
        let models = data
            .as_object_mut()
            .context("Expected config object")?
            .entry("model_overrides")
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .context("Invalid model overrides")?;
        let fields = models
            .entry(&self.model)
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .context("Invalid model settings")?;
        for (key, val) in [
            ("working_context_window", working),
            ("auto_compact_tokens", auto),
        ] {
            if let Some(n) = val {
                fields.insert(key.into(), n.into());
            } else {
                fields.remove(key);
            }
        }
        if fields.is_empty() {
            models.remove(&self.model);
        }
        let updated = Models::load(&data)?;
        crate::atomic(&home.join("config.json"), &data)?;
        self.models = updated;
        Ok(())
    }

    // Total context includes generated tokens. Never wait for an input larger
    // than the endpoint accepts before asking for compaction.
    pub(crate) fn compaction_budgets(&self, window: u64) -> (Option<u64>, u64) {
        let (threshold, keep) = self.default_budget(window);
        let Some(n) = self.limits().and_then(|o| o.auto_compact_tokens) else {
            return (threshold, keep);
        };
        (Some(n.get().min(threshold.unwrap_or(u64::MAX))), keep)
    }
}

#[derive(Clone, Copy, Deserialize, schemars::JsonSchema)]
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
    /// Parse the model preferences and check custom token rates.
    pub fn load(cfg: &Value) -> Result<Self> {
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

/// Per-model editor values and effective session limits, in tokens.
#[derive(Clone, Copy, Default)]
#[non_exhaustive]
pub struct ContextLimits {
    /// User working budget; zero explicitly selects the full window.
    pub working: Option<u64>,
    /// User's optional earlier automatic compaction threshold.
    pub auto: Option<u64>,
    /// Catalog working budget if no override exists.
    pub default_budget: Option<u64>,
    /// Published input ceiling, separate from the total context window.
    pub max_input: Option<u64>,
    /// Standard pricing includes this many input tokens.
    pub price_break: Option<u64>,
    /// Upper bound on automatic compaction for this session.
    pub limit: u64,
    /// Recent-history budget for SELF summarization.
    pub keep: u64,
}
impl ContextLimits {
    /// Only report an advisory target below the effective compaction threshold.
    pub fn working_budget(self) -> Option<u64> {
        self.working
            .or(self.default_budget)
            .filter(|&n| n > 0 && n < self.auto.unwrap_or(self.limit).min(self.limit))
    }
}
