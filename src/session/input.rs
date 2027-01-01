//! Serialize the wire view straight from a stable transcript snapshot. Local
//! history retains provider IDs that must not be sent back on a new request.
use super::{CacheTtl, Mode, Session};
use anyhow::{Result, ensure};
use async_openai::types::responses::IncludeEnum;
use serde::{Serialize, Serializer, ser::Error as _};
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
    /// Mark the system prompt and the stable history for caching.
    /// Bridges that place their own breakpoints leave marked requests alone.
    pub(crate) fn cache_for(&mut self, ttl: CacheTtl) {
        if let Items::History(h) = &mut self.input {
            h.cache_ttl = Some(ttl);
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
        // Peer digests are deltas, not part of the prefix. The socket parent keeps
        // earlier digests; a full replay includes only the current one.
        matches!(&self.input, Items::History(h) if h.local && h.results.is_none())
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
    pub(crate) fn replayable(&self) -> bool {
        matches!(self.input, Items::Standalone(_)) || self.full_len().is_some()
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
                    cache: None,
                })
            })
    }
    /// Mark the last cacheable item of the system prompt and of the stable history.
    fn marked(&self, ttl: CacheTtl) -> Vec<LocalItem<'_>> {
        let items: Vec<_> = self.sendable().collect();
        // Peer context is rebuilt for every request, so never cache past it.
        let stable = items.len() - usize::from(self.peer_context.is_some());
        let start = items[..stable]
            .iter()
            .take_while(|v| v.item["role"] == "developer" && !v.as_user)
            .count();
        let (system, history) = items[..stable].split_at(start);
        let marks = [
            system.iter().rposition(LocalItem::cacheable),
            history
                .iter()
                .rposition(LocalItem::cacheable)
                .map(|i| start + i),
        ];
        let mark = |(i, item)| LocalItem {
            cache: marks.contains(&Some(i)).then_some(CacheControl { ttl }),
            ..item
        };
        items.into_iter().enumerate().map(mark).collect()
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
        match self.cache_ttl {
            Some(ttl) => serializer.collect_seq(self.marked(ttl)),
            None => serializer.collect_seq(self.sendable()),
        }
    }
}

/// An Anthropic cache breakpoint. Everything up to it can be cached.
#[derive(Serialize)]
#[serde(tag = "type", rename = "ephemeral")]
struct CacheControl {
    ttl: CacheTtl,
}

struct LocalItem<'a> {
    item: &'a Value,
    as_user: bool,
    cache: Option<CacheControl>,
}
// Anthropic rejects a marker on blank text.
fn cacheable_part(part: &Value) -> bool {
    part["type"] == "input_text" && part["text"].as_str().is_some_and(|s| !s.trim().is_empty())
}
impl LocalItem<'_> {
    fn cacheable(&self) -> bool {
        self.item["type"] == "message"
            && self.item["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(cacheable_part))
    }
    /// The content with the breakpoint on its last cacheable part.
    fn marked_content(&self) -> serde_json::Result<Option<Value>> {
        let Some(cache) = &self.cache else {
            return Ok(None);
        };
        let mut content = self.item["content"].clone();
        let mut parts = content.as_array_mut().into_iter().flatten();
        if let Some(part) = parts.rfind(|v| cacheable_part(v)) {
            part["cache_control"] = serde_json::to_value(cache)?;
        }
        Ok(Some(content))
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
            let content = self.marked_content().map_err(S::Error::custom)?;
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
        }
    }
}
