//! Session history and the clean checkpoint used to resume a conversation.
pub mod compaction;
mod discovery;
mod document;
mod environment;
mod events;
mod fork;
pub(crate) mod images;
mod input;
pub mod journal;
mod metadata;
mod models;
mod pending;
mod store;
#[cfg(test)]
mod tests;
pub mod undo;

pub(crate) use discovery::{AccessError, TrashBatch, active_under, inventory, rename_checked};
pub use discovery::{
    all, browse, browse_paths, list, remove, rename, resolve, trash, trash_with_folder,
};
pub use events::LogEvent;
pub(crate) use input::ModelInput;
pub use metadata::{Meta, Mode};
pub(crate) use models::CacheTtl;
pub use models::{ContextLimits, Models};

use anyhow::Result;
use compaction::{LocalContext, Plan};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Arc};

// A result must consume exactly one earlier call, even across an edit boundary.
#[derive(Default)]
struct ToolPairs<'a> {
    // Keep insertion order for interruption repair. Never remove a consumed ID.
    calls: indexmap::IndexMap<&'a str, bool>,
}
impl<'a> ToolPairs<'a> {
    fn accept(&mut self, item: &'a Value) -> bool {
        let id = item["call_id"].as_str().filter(|id| !id.is_empty());
        match item["type"].as_str() {
            Some("function_call") => {
                let Some(id) = id else { return false };
                let indexmap::map::Entry::Vacant(entry) = self.calls.entry(id) else {
                    return false;
                };
                entry.insert(false);
            }
            Some("function_call_output") => {
                let Some(done) = id.and_then(|id| self.calls.get_mut(id)) else {
                    return false;
                };
                return !std::mem::replace(done, true);
            }
            _ => (),
        }
        true
    }
    fn valid(mut items: impl Iterator<Item = &'a Value>) -> bool {
        let mut pairs = Self::default();
        items.all(|v| pairs.accept(v)) && pairs.calls.values().all(|&done| done)
    }
    fn repair(items: &mut Vec<Value>) {
        let mut pairs = ToolPairs::default();
        let keep: Vec<_> = items.iter().map(|item| pairs.accept(item)).collect();
        let missing: Vec<_> = pairs
            .calls
            .into_iter()
            .filter(|(_, done)| !done)
            .map(|(id, _)| tool_output(id, "[interrupted before completion]"))
            .collect();
        let mut keep = keep.into_iter();
        items.retain(|_| keep.next().unwrap_or(false));
        items.extend(missing);
    }
}

// An edit forks the saved prefix, not the unsaved results. Both versions
// end in items[tail..] until the provider accepts one of them.
#[derive(Clone)]
struct Fallback {
    prefix: Arc<Vec<Value>>,
    tail: usize,
}

#[derive(Default, Clone)]
struct Transcript {
    // Blocking jobs must own a stable snapshot even if the caller goes
    // away. Normally their handles drop before the next append.
    items: Arc<Vec<Value>>,
    // The on-disk prefix is immutable between saves. Appending does not copy it.
    saved_len: usize,
    // In-memory proof that the accepted prefix still belongs to this history.
    anchor: Option<uuid::Uuid>,
    fingerprint: Option<document::Fingerprint>,
    // Only a completed mirrored save can authorize a pending suffix.
    mirrored: bool,
    // Optional exact bytes of a mirrored checkpoint, only between tool batches.
    cache: Option<Arc<document::Mirror>>,
    fallback: Option<Fallback>,
}
impl Transcript {
    fn push(&mut self, item: Value) {
        Arc::make_mut(&mut self.items).push(item);
    }
    fn repair(&mut self) {
        self.cache = None;
        self.anchor = None;
        ToolPairs::repair(Arc::make_mut(&mut self.items));
        self.saved_len = self.saved_len.min(self.items.len());
        self.fingerprint = None;
    }
    fn adopt(&mut self, mut edit: Vec<Value>) {
        self.cache = None;
        self.anchor = None;
        let tail = edit.len();
        let old = Arc::make_mut(&mut self.items);
        edit.extend(old.drain(self.saved_len..));
        if let Some(fallback) = &mut self.fallback {
            // On a second edit, the already-saved part of the common suffix
            // belongs to the original recovery history, not the new edit.
            Arc::make_mut(&mut fallback.prefix).extend(old.drain(fallback.tail..));
            fallback.tail = tail;
        } else {
            self.fallback = Some(Fallback {
                prefix: std::mem::take(&mut self.items),
                tail,
            });
        }
        self.saved_len = tail;
        self.fingerprint = None;
        self.items = Arc::new(edit);
    }
    fn rollback(&mut self) -> bool {
        let Some(mut fallback) = self.fallback.take() else {
            return false;
        };
        Arc::make_mut(&mut fallback.prefix)
            .extend(Arc::make_mut(&mut self.items).drain(fallback.tail..));
        self.items = fallback.prefix;
        self.repair();
        self.saved_len = self.items.len();
        true
    }
}

/// Construct an OpenAI Responses message item with a single `input_text` part.
// Editable transcript items are the JSON boundary. Move owned strings into
// the document: serde_json::to_value would copy text and base64 payloads.
pub fn message(role: &str, text: impl Into<String>) -> Value {
    let mut item = json!({"type":"message","role":role,"content":[{"type":"input_text"}]});
    item["content"][0]["text"] = Value::String(text.into());
    item
}
pub(crate) fn user_message(text: String, images: Vec<(usize, String)>) -> Value {
    if images.is_empty() {
        return message("user", text);
    }
    let mut parts = Vec::with_capacity(2 * images.len() + 1);
    let mut start = 0;
    for (end, url) in images {
        if end > start || parts.is_empty() {
            parts.push(json!({"type":"input_text", "text": &text[start..end]}));
        }
        start = end;
        let mut part = json!({"type":"input_image"});
        part["image_url"] = Value::String(url);
        parts.push(part);
    }
    if start < text.len() {
        parts.push(json!({"type":"input_text", "text": &text[start..]}));
    }
    let mut input = json!({"type":"message", "role":"user"});
    input["content"] = Value::Array(parts);
    input
}
/// Construct an OpenAI Responses `function_call_output` item for `id`.
pub fn tool_output(id: &str, text: impl Into<String>) -> Value {
    let mut item = json!({"type":"function_call_output","call_id":id});
    item["output"] = Value::String(text.into());
    item
}

// A concurrent fork can keep the open file description alive until exec.
// Unlock when the last session or publishing worker drops its guard, rather
// than relying on the last OS descriptor to close at that exact point.
struct SessionLock(fs::File, std::sync::Mutex<()>);

/// A background job can publish telemetry without holding the transcript.
#[derive(Clone)]
pub(crate) struct EventLog {
    path: PathBuf,
    lock: Arc<SessionLock>,
}
impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Open, locked conversation session owning metadata and transcript history.
pub struct Session {
    /// Directory storing `session.json`, journals, outputs, and `transcript.json`.
    pub dir: PathBuf,
    /// Persisted session configuration, usage counters, and cost estimates.
    pub meta: Meta,
    lock: Arc<SessionLock>,
    snapshot_timeouts: Arc<std::sync::atomic::AtomicU8>,
    transcript: Transcript,
    /// External transcript replacements accepted since the session was opened.
    pub transcript_edits: u64,
    previous: Option<String>,
    tool: Option<crate::shell::ToolMode>,
}
impl Session {
    /// Append a raw Responses item to the in-memory transcript.
    pub fn push(&mut self, item: Value) {
        self.transcript.push(item)
    }
    /// Inject the initial workspace context developer item on a fresh session.
    pub fn begin(&mut self, context: &str) {
        if self.previous.is_none()
            && self.transcript.items.is_empty()
            && (self.meta.mode == Mode::Api || self.meta.calls == 0)
        {
            self.push(message("developer", context))
        }
    }
    pub(crate) fn mark_prefix(&mut self) -> uuid::Uuid {
        let anchor = uuid::Uuid::new_v4();
        self.transcript.anchor = Some(anchor);
        anchor
    }
    pub(crate) fn items(&self) -> &[Value] {
        &self.transcript.items
    }
    // A pending steer sends only the required outputs. Its successor neither
    // validates the editable prefix nor measures its size.
    pub(crate) fn append_successor(&mut self, mut output: Vec<Value>) {
        self.transcript.anchor = None;
        Arc::make_mut(&mut self.transcript.items).append(&mut output);
    }
    pub(crate) fn rollback_prefix(&self) -> &[Value] {
        self.transcript.fallback.as_ref().map_or(&[], |f| &f.prefix)
    }
    /// Record a provider response `id` and its `output` items into session history.
    pub fn accept(&mut self, id: &str, output: impl Into<Vec<Value>>, finished: bool) {
        if self.meta.mode == Mode::Api {
            self.previous = Some(id.to_owned());
            if finished {
                self.meta.clean = self.previous.clone();
                self.meta.clean_context = Some(self.meta.context);
                self.meta.clean_tool = self.tool;
            }
            self.transcript = Transcript::default();
        } else {
            self.transcript.anchor = None;
            self.transcript.fallback = None;
            Arc::make_mut(&mut self.transcript.items).append(&mut output.into());
        }
    }

    // A successful, full SELF request measures the input, not its output.
    pub(crate) async fn checkpoint_usage(
        &mut self,
        context: LocalContext,
        tokens: Option<u64>,
    ) -> Result<()> {
        debug_assert_eq!(
            self.meta.mode,
            Mode::Local,
            "checkpoint_usage applies only to local mode"
        );
        let items = Arc::clone(&self.transcript.items);
        self.meta.compaction_usage = match tokens {
            Some(n) if n > 0 => {
                Some(crate::runtime::cpu(move || context.checkpoint(&items, n)).await?)
            }
            _ => None,
        };
        Ok(())
    }

    pub(crate) async fn context_size(&self, context: LocalContext) -> Result<u64> {
        debug_assert_eq!(
            self.meta.mode,
            Mode::Local,
            "context_size applies only to local mode"
        );
        let items = Arc::clone(&self.transcript.items);
        let usage = self.meta.compaction_usage;
        crate::runtime::cpu(move || context.size(&items, usage)).await
    }
    pub(crate) async fn plan(&self, keep: u64) -> Result<Option<Plan>> {
        let snapshot = Arc::clone(&self.transcript.items);
        crate::runtime::cpu(move || Plan::build(&snapshot, keep)).await
    }

    /// Repair in-memory session state after a cancelled or failed turn.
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
    /// Restore the last provider-accepted transcript prefix after a rejected edit.
    pub fn rollback(&mut self) -> bool {
        self.transcript.rollback()
    }
}
