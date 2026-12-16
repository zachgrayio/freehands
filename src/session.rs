//! Session history and the clean checkpoint used to resume a conversation.
pub mod compaction;
mod metadata;
mod store;
#[cfg(test)]
mod tests;

pub use metadata::{Meta, Mode};
pub use store::list;

use anyhow::Result;
use compaction::Plan;
use serde_json::{Value, json};
use std::{collections::HashSet, fs, path::PathBuf, sync::Arc};

// A result must consume exactly one earlier call, even across an edit boundary.
#[derive(Default)]
struct ToolPairs {
    seen: HashSet<String>,
    pending: Vec<String>,
}
impl ToolPairs {
    fn accept(&mut self, item: &Value) -> bool {
        let id = item["call_id"].as_str().filter(|id| !id.is_empty());
        match item["type"].as_str() {
            Some("function_call") => {
                let Some(id) = id else { return false };
                if !self.seen.insert(id.to_owned()) {
                    return false;
                }
                self.pending.push(id.to_owned());
            }
            Some("function_call_output") => {
                let Some(i) = self.pending.iter().position(|p| Some(p.as_str()) == id) else {
                    return false;
                };
                self.pending.remove(i);
            }
            _ => (),
        }
        true
    }
    fn valid<'a>(mut items: impl Iterator<Item = &'a Value>) -> bool {
        let mut pairs = Self::default();
        items.all(|v| pairs.accept(v)) && pairs.pending.is_empty()
    }
    fn repair(items: &mut Vec<Value>) {
        let mut pairs = Self::default();
        items.retain(|v| pairs.accept(v));
        for id in pairs.pending {
            items.push(tool_output(&id, "[interrupted before completion]"));
        }
    }
}

#[derive(Default)]
struct Transcript {
    items: Arc<Vec<Value>>,
    // The on-disk prefix is immutable between saves. Appending does not copy it.
    saved_len: usize,
    fallback: Option<Arc<Vec<Value>>>,
    // Invalidate whenever the append-only prefix is rewritten.
    checkpoint: Option<(String, usize, u64)>,
}
impl Transcript {
    fn push(&mut self, item: Value) {
        if let Some(v) = &mut self.fallback {
            Arc::make_mut(v).push(item.clone())
        }
        Arc::make_mut(&mut self.items).push(item);
    }
    fn repair(&mut self) {
        ToolPairs::repair(Arc::make_mut(&mut self.items));
        if let Some(fallback) = &mut self.fallback {
            ToolPairs::repair(Arc::make_mut(fallback));
        }
        self.saved_len = self.saved_len.min(self.items.len());
    }
    fn adopt(&mut self, mut edit: Vec<Value>) {
        let prefix = edit.len();
        edit.extend_from_slice(&self.items[self.saved_len..]);
        self.saved_len = prefix;
        self.fallback.get_or_insert_with(|| self.items.clone());
        self.checkpoint = None;
        self.items = Arc::new(edit);
    }
    fn rollback(&mut self) -> bool {
        if let Some(v) = self.fallback.take() {
            self.checkpoint = None;
            self.saved_len = v.len();
            self.items = v;
            true
        } else {
            false
        }
    }
}

pub fn message(role: &str, text: &str) -> Value {
    json!({"type":"message","role":role,"content":[{"type":"input_text","text":text}]})
}
pub fn tool_output(id: &str, text: &str) -> Value {
    json!({"type":"function_call_output","call_id":id,"output":text})
}

pub struct Session {
    pub dir: PathBuf,
    pub meta: Meta,
    lock: Arc<fs::File>,
    transcript: Transcript,
    previous: Option<String>,
}
impl Session {
    pub fn push(&mut self, item: Value) {
        self.transcript.push(item)
    }
    pub fn begin(&mut self, context: &str) {
        if self.previous.is_none()
            && self.transcript.items.is_empty()
            && (self.meta.mode == Mode::Api || self.meta.calls == 0)
        {
            self.push(message("developer", context))
        }
    }
    pub fn input(&self) -> Value {
        self.input_builder()()
    }
    pub(crate) fn input_builder(&self) -> impl FnOnce() -> Value + Send + 'static + use<> {
        let api = self.meta.mode == Mode::Api;
        let id = self.meta.id.clone();
        let previous = self.previous.clone();
        let snapshot = self.transcript.items.clone();
        move || {
            let mut items = snapshot.as_ref().clone();
            if !api {
                items.retain(|x| {
                    x["type"] != "reasoning"
                        || x["encrypted_content"]
                            .as_str()
                            .is_some_and(|v| !v.is_empty())
                });
                for v in &mut items {
                    if matches!(
                        v["type"].as_str(),
                        Some("message" | "reasoning" | "function_call")
                    ) {
                        v.as_object_mut().unwrap().remove("id");
                    }
                }
            }
            let mut body = json!({"store":api,"prompt_cache_key":id});
            body["input"] = Value::Array(items);
            if !api {
                body["include"] = json!(["reasoning.encrypted_content"])
            } else if let Some(id) = &previous {
                body["previous_response_id"] = json!(id)
            }
            body
        }
    }
    pub fn accept(&mut self, id: &str, output: &[Value], finished: bool) {
        if self.meta.mode == Mode::Api {
            self.previous = Some(id.to_owned());
            if finished {
                self.meta.clean = self.previous.clone();
                self.meta.clean_context = Some(self.meta.context);
            }
            self.transcript = Transcript::default();
        } else {
            self.transcript.fallback = None;
            // The provider measured the input prefix. Estimate only subsequent items.
            self.transcript.checkpoint = (self.meta.measured && self.meta.context > 0).then(|| {
                (
                    self.meta.model.clone(),
                    self.transcript.items.len(),
                    self.meta.context,
                )
            });
            for v in output {
                self.push(v.clone())
            }
        }
    }

    pub(crate) async fn context_size(&self) -> Result<u64> {
        let t = &self.transcript;
        let (start, count) = t
            .checkpoint
            .as_ref()
            .filter(|(model, _, _)| model == &self.meta.model)
            .map_or((0, 0), |(_, len, count)| (*len, *count));
        let items = t.items.clone();
        crate::runtime::cpu(move || count.saturating_add(compaction::tokens(&items[start..]))).await
    }
    pub(crate) async fn plan(&self, keep: u64, window: u64) -> Result<Option<Plan>> {
        let snapshot = self.transcript.items.clone();
        crate::runtime::cpu(move || Plan::build(&snapshot, keep, window)).await
    }

    pub fn interrupt(&mut self) {
        if self.meta.mode == Mode::Api {
            self.previous = self.meta.clean.clone();
            self.meta.context = self.meta.clean_context.unwrap_or(0);
            self.transcript = Transcript::default()
        } else {
            self.transcript.repair();
            self.push(message("developer", "[harness] Previous turn interrupted."))
        }
    }
    pub fn rollback(&mut self) -> bool {
        self.transcript.rollback()
    }
}
