//! Serialize the wire view straight from a stable transcript snapshot. Local
//! history retains provider IDs that must not be sent back on a new request.
use super::{Mode, Session};
use anyhow::{Result, ensure};
use async_openai::types::responses::IncludeEnum;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::sync::Arc;

/// Prompt cache lifetime requested for Claude models on a custom base URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CacheTtl {
    /// Cheaper writes, for work without long pauses.
    #[serde(rename = "5m")]
    FiveMinutes,
    /// Costlier writes that survive a pause between messages.
    #[serde(rename = "1h")]
    OneHour,
    /// Send no cache markers and leave placement to the endpoint.
    #[serde(rename = "provider")]
    Provider,
}
impl CacheTtl {
    /// Accepted configuration values.
    pub const NAMES: [&str; 3] = ["5m", "1h", "provider"];
    /// Unknown when the endpoint chooses.
    pub(crate) fn seconds(self) -> Option<u64> {
        match self {
            Self::FiveMinutes => Some(300),
            Self::OneHour => Some(3600),
            Self::Provider => None,
        }
    }
}
impl std::str::FromStr for CacheTtl {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Self::deserialize(Value::from(s))
            .map_err(|_| format!("expected one of {}", Self::NAMES.join(", ")))
    }
}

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
    anchor: Option<uuid::Uuid>,
    start: usize,
    // Wire-only: transcript edits and compaction must never replace the SELF prompt.
    developer_prefix: Option<Value>,
    // Per-request editor bindings are neither prompt text nor persistent history.
    runner_context: Option<Box<Value>>,
    peer_context: Option<Value>,
    results: Option<Vec<usize>>,
    // Claude bridges hoist developer messages into the system prompt. One added
    // mid-conversation would then change the cached prefix on every request.
    late_developer_as_user: bool,
    cache_ttl: Option<CacheTtl>,
}

impl Session {
    pub(crate) fn model_input(&self, runner_context: &str, prefix: Option<String>) -> ModelInput {
        let api = self.meta.mode == Mode::Api;
        ModelInput {
            prompt_cache_key: self.meta.id.clone(),
            store: api,
            include: (!api).then_some([IncludeEnum::ReasoningEncryptedContent]),
            previous_response_id: if api { self.previous.clone() } else { None },
            input: Items::History(History {
                items: Arc::clone(&self.transcript.items),
                local: !api,
                anchor: self.transcript.anchor,
                start: 0,
                developer_prefix: prefix.map(|s| super::message("developer", s)),
                runner_context: (!runner_context.is_empty())
                    .then(|| Box::new(super::message("developer", runner_context))),
                peer_context: None,
                results: None,
                late_developer_as_user: false,
                cache_ttl: None,
            }),
        }
    }

    /// Materialize an independent JSON document for callers that need one.
    /// The transport serializes the borrowed view directly instead.
    ///
    /// # Panics
    ///
    /// Panics if the internal JSON request representation fails to serialize.
    pub fn input(&self) -> Value {
        serde_json::to_value(self.model_input("", None)).expect("JSON request")
    }
}

impl ModelInput {
    // Both developer messages precede the transcript and must match the parent.
    pub(crate) fn continuation_prefix(&self) -> [Option<&Value>; 2] {
        match &self.input {
            Items::History(h) => [h.developer_prefix.as_ref(), h.runner_context.as_deref()],
            Items::Standalone(_) => [None, None],
        }
    }
    pub(crate) fn peer_tail(&mut self, text: &str) {
        if !text.is_empty()
            && let Items::History(h) = &mut self.input
        {
            h.peer_context = Some(super::message("developer", text));
        }
    }
    /// Send developer messages that follow the first user message with the user
    /// role. Wire-only: the transcript keeps the original role.
    pub(crate) fn late_developer_as_user(&mut self) {
        if let Items::History(h) = &mut self.input {
            h.late_developer_as_user = true;
        }
    }
    /// Mark the system prompt, the previous request and the stable history for caching.
    /// Bridges that place their own breakpoints leave marked requests alone.
    pub(crate) fn cache_for(&mut self, ttl: CacheTtl) {
        if let Items::History(h) = &mut self.input {
            h.cache_ttl = (ttl != CacheTtl::Provider).then_some(ttl);
        }
    }
    pub(crate) fn standalone(prompt_cache_key: String, prompt: String) -> Self {
        Self {
            prompt_cache_key,
            store: false,
            include: Some([IncludeEnum::ReasoningEncryptedContent]),
            previous_response_id: None,
            input: Items::Standalone([super::message("user", prompt)]),
        }
    }

    // After encoding, transfer the exact wire identifiers to the response loop.
    pub(crate) fn into_route(self) -> (String, Option<String>) {
        (self.prompt_cache_key, self.previous_response_id)
    }
    pub(crate) fn can_resume(&self) -> bool {
        matches!(&self.input,Items::History(h) if h.local && h.peer_context.is_none() && h.results.is_none())
    }
    pub(crate) fn resume(&mut self, anchor: uuid::Uuid, through: usize, id: String) -> bool {
        let Items::History(h) = &mut self.input else {
            return false;
        };
        if h.anchor != Some(anchor) || through >= h.items.len() {
            return false;
        }
        // The parent already contains the prefix. `through` counts only transcript items.
        h.developer_prefix = None;
        h.runner_context = None;
        h.start = through;
        self.previous_response_id = Some(id);
        true
    }
    pub(crate) fn full_len(&self) -> Option<usize> {
        match &self.input {
            Items::History(h)
                if h.local && h.results.is_none() && self.previous_response_id.is_none() =>
            {
                Some(h.items.len())
            }
            _ => None,
        }
    }

    pub(crate) fn continue_with(&mut self, parent: &str, required: &[String]) -> Result<()> {
        // Only send outputs requested on this socket, in stub order.
        let Items::History(input) = &mut self.input else {
            anyhow::bail!("Missing tool results")
        };
        ensure!(!required.is_empty(), "Missing pending stubs");
        let mut slots: std::collections::HashMap<_, _> = required
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        ensure!(slots.len() == required.len(), "Duplicate pending stub");
        let mut results = vec![0; required.len()];
        for (i, item) in input.items.iter().enumerate().rev() {
            if item["type"] == "function_call_output"
                && let Some(slot) = item["call_id"].as_str().and_then(|id| slots.remove(id))
            {
                results[slot] = i;
                if slots.is_empty() {
                    break;
                }
            }
        }
        ensure!(slots.is_empty(), "Required tool result unavailable");
        input.results = Some(results);
        self.previous_response_id = Some(parent.into());
        Ok(())
    }
}

impl History {
    fn sendable(&self) -> impl Iterator<Item = LocalItem<'_>> {
        // A continuation omits items the parent already has, so look there too.
        let mut conversation = self.items[..self.start].iter().any(|v| v["role"] == "user");
        self.developer_prefix
            .iter()
            .chain(self.runner_context.as_deref())
            .chain(self.items[self.start..].iter())
            .chain(self.peer_context.iter())
            .filter_map(move |item| {
                conversation |= item["role"] == "user";
                let as_user =
                    self.late_developer_as_user && conversation && item["role"] == "developer";
                (item["type"] != "reasoning"
                    || item["encrypted_content"]
                        .as_str()
                        .is_some_and(|v| !v.is_empty()))
                .then_some(LocalItem {
                    item,
                    as_user,
                    cache_ttl: None,
                })
            })
    }
    fn local_items(&self) -> Vec<LocalItem<'_>> {
        let mut items: Vec<_> = self.sendable().collect();
        if self.cache_ttl.is_some() {
            // Peer context is rebuilt for every request, so never cache past it.
            let stable = items.len() - usize::from(self.peer_context.is_some());
            let system = items[..stable]
                .iter()
                .take_while(|v| v.item["role"] == "developer" && !v.as_user)
                .count();
            // The provider only searches a few blocks back from a marker. Mark the
            // previous request's end too, or a large tool batch hides its entry.
            let previous = items[system..stable]
                .iter()
                .rposition(|v| v.generated())
                .map_or(system, |i| system + i);
            for range in [0..system, system..previous, previous..stable] {
                if let Some(last) = items[range].iter_mut().rfind(|v| v.cacheable()) {
                    last.cache_ttl = self.cache_ttl;
                }
            }
        }
        items
    }
}
impl Serialize for History {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(indices) = &self.results {
            return serializer.collect_seq(indices.iter().map(|&i| &self.items[i]));
        }
        if !self.local {
            return serializer.collect_seq(self.items.iter().chain(self.peer_context.iter()));
        }
        serializer.collect_seq(self.local_items())
    }
}

struct LocalItem<'a> {
    item: &'a Value,
    as_user: bool,
    cache_ttl: Option<CacheTtl>,
}
// Anthropic rejects a marker on blank text.
fn cacheable_part(part: &Value) -> bool {
    part["type"] == "input_text" && part["text"].as_str().is_some_and(|s| !s.trim().is_empty())
}
impl LocalItem<'_> {
    fn generated(&self) -> bool {
        self.item["role"] == "assistant"
            || matches!(
                self.item["type"].as_str(),
                Some("reasoning" | "function_call")
            )
    }
    fn cacheable(&self) -> bool {
        self.item["type"] == "message"
            && self.item["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(cacheable_part))
    }
}
impl Serialize for LocalItem<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if matches!(
            self.item["type"].as_str(),
            Some("message" | "reasoning" | "function_call")
        ) && let Some(fields) = self.item.as_object()
        {
            let user = Value::from("user");
            let content = self.cache_ttl.map(|ttl| {
                let mut content = self.item["content"].clone();
                if let Some(part) = content
                    .as_array_mut()
                    .and_then(|parts| parts.iter_mut().rfind(|v| cacheable_part(v)))
                {
                    part["cache_control"] = serde_json::json!({"type": "ephemeral", "ttl": ttl});
                }
                content
            });
            serializer.collect_map(fields.iter().filter(|(key, _)| *key != "id").map(
                |(key, value)| {
                    let value = match key.as_str() {
                        "role" if self.as_user => &user,
                        "content" => content.as_ref().unwrap_or(value),
                        _ => value,
                    };
                    (key, value)
                },
            ))
        } else {
            self.item.serialize(serializer)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{message, tool_output};

    fn marked(items: Vec<Value>, peer: &str, ttl: CacheTtl) -> Vec<(usize, Value)> {
        let mut input = ModelInput {
            prompt_cache_key: String::new(),
            store: false,
            include: None,
            previous_response_id: None,
            input: Items::History(History {
                items: Arc::new(items),
                local: true,
                anchor: None,
                start: 0,
                developer_prefix: Some(message("developer", "system")),
                runner_context: None,
                peer_context: None,
                results: None,
                late_developer_as_user: true,
                cache_ttl: None,
            }),
        };
        input.peer_tail(peer);
        input.cache_for(ttl);
        let wire = serde_json::to_value(&input).expect("input");
        let items = wire["input"].as_array().expect("items").iter().enumerate();
        items
            .flat_map(|(i, v)| {
                let parts = v["content"].as_array().into_iter().flatten();
                parts.filter_map(move |p| Some((i, p.get("cache_control")?["ttl"].clone())))
            })
            .collect()
    }

    #[test]
    fn cache_markers_stop_before_peer_context_and_skip_unmarkable_items() {
        let items = vec![
            message("developer", "project"),
            message("user", "go"),
            message("developer", "meter"),
            message("user", " "),
            tool_output("c", "out"),
        ];
        let at = |a: usize, b: usize, ttl: &str| vec![(a, ttl.into()), (b, ttl.into())];
        for peer in ["", "peers changed"] {
            assert_eq!(
                marked(items.clone(), peer, CacheTtl::OneHour),
                at(1, 3, "1h")
            );
            assert_eq!(
                marked(items.clone(), peer, CacheTtl::FiveMinutes),
                at(1, 3, "5m")
            );
            assert!(marked(items.clone(), peer, CacheTtl::Provider).is_empty());
        }
    }

    #[test]
    fn a_large_tool_batch_keeps_the_previous_request_marked() {
        let mut items = vec![message("user", "go"), message("developer", "meter 1")];
        for i in 0..30 {
            items.push(serde_json::json!({
                "type": "function_call", "name": "bash", "call_id": i.to_string(), "arguments": "{}"
            }));
        }
        for i in 0..30 {
            items.push(tool_output(&i.to_string(), "out"));
        }
        items.push(message("developer", "meter 2"));
        let at: Vec<_> = marked(items, "peers", CacheTtl::OneHour)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        assert_eq!(at, [0, 2, 63]);
    }

    #[test]
    fn cache_ttl_names_parse() {
        for name in CacheTtl::NAMES {
            let ttl: CacheTtl = name.parse().expect("name");
            assert_eq!(serde_json::to_value(ttl).expect("json"), name);
        }
        assert!("2h".parse::<CacheTtl>().is_err());
    }
}
