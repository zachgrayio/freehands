//! Serialize the wire view straight from a stable transcript snapshot. Local
//! history retains provider IDs that must not be sent back on a new request.
use super::{Mode, Session};
use anyhow::{Context, Result, ensure};
use async_openai::types::responses::IncludeEnum;
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::sync::Arc;

#[derive(Serialize)]
pub(crate) struct ModelInput {
    pub prompt_cache_key: String,
    store: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    include: Option<[IncludeEnum; 1]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_response_id: Option<String>,
    input: Items,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Items {
    History(History),
    Standalone([Value; 1]),
}

struct History {
    items: Arc<Vec<Value>>,
    local: bool,
    // Per-request editor bindings are neither prompt text nor persistent history.
    runner_context: Option<Value>,
    results: Option<Vec<usize>>,
}

impl Session {
    pub(crate) fn model_input(&self, runner_context: &str) -> ModelInput {
        let api = self.meta.mode == Mode::Api;
        ModelInput {
            prompt_cache_key: self.meta.id.clone(),
            store: api,
            include: (!api).then_some([IncludeEnum::ReasoningEncryptedContent]),
            previous_response_id: if api { self.previous.clone() } else { None },
            input: Items::History(History {
                items: Arc::clone(&self.transcript.items),
                local: !api,
                runner_context: (!runner_context.is_empty())
                    .then(|| super::message("developer", runner_context)),
                results: None,
            }),
        }
    }

    /// Materialize an independent JSON document for callers that need one.
    /// The transport serializes the borrowed view directly instead.
    pub fn input(&self) -> Value {
        serde_json::to_value(self.model_input("")).expect("JSON request")
    }
}

impl ModelInput {
    pub(crate) fn standalone(prompt_cache_key: String, prompt: String) -> Self {
        Self {
            prompt_cache_key,
            store: false,
            include: None,
            previous_response_id: None,
            input: Items::Standalone([super::message("user", prompt)]),
        }
    }

    pub(crate) fn continue_with(&mut self, parent: &str, required: &[String]) -> Result<()> {
        // Only send outputs requested on this socket, in stub order.
        let Items::History(input) = &mut self.input else {
            anyhow::bail!("Missing tool results")
        };
        ensure!(!required.is_empty(), "Missing pending stubs");
        let results = required
            .iter()
            .map(|id| {
                input
                    .items
                    .iter()
                    .rposition(|v| v["type"] == "function_call_output" && v["call_id"] == *id)
                    .context("Required tool result unavailable")
            })
            .collect::<Result<_>>()?;
        input.results = Some(results);
        self.previous_response_id = Some(parent.into());
        Ok(())
    }
}

impl Serialize for History {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(indices) = &self.results {
            return serializer.collect_seq(indices.iter().map(|&i| &self.items[i]));
        }
        if !self.local {
            return self.items.serialize(serializer);
        }
        serializer.collect_seq(
            self.runner_context
                .iter()
                .chain(self.items.iter())
                .filter_map(|item| {
                    (item["type"] != "reasoning"
                        || item["encrypted_content"]
                            .as_str()
                            .is_some_and(|v| !v.is_empty()))
                    .then_some(LocalItem(item))
                }),
        )
    }
}

struct LocalItem<'a>(&'a Value);
impl Serialize for LocalItem<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if matches!(
            self.0["type"].as_str(),
            Some("message" | "reasoning" | "function_call")
        ) && let Some(fields) = self.0.as_object()
        {
            serializer.collect_map(fields.iter().filter(|(key, _)| *key != "id"))
        } else {
            self.0.serialize(serializer)
        }
    }
}
