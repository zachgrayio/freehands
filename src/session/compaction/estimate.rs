//! SELF only. Count content, not the JSON envelope or opaque provider state.
use itertools::Itertools;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) fn chars(v: &Value) -> u64 {
    match v {
        Value::String(s) => s.chars().count() as u64,
        Value::Array(a) => a.iter().map(chars).sum(),
        Value::Object(o) => {
            if matches!(
                v["type"].as_str(),
                Some("image" | "input_image" | "image_url")
            ) {
                return 4800;
            }
            o.iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.as_str(),
                        "id" | "signature" | "encrypted_content" | "thought_signature"
                    )
                })
                .map(|(_, value)| chars(value))
                .sum()
        }
        _ => 0,
    }
}

pub(in crate::session) fn tokens(items: &[Value]) -> u64 {
    items.iter().map(chars).sum::<u64>().div_ceil(4)
}

// Sort object keys like upstream. Stream strings directly into the digest so a
// checkpoint never needs a second copy of the transcript or its attachments.
fn fingerprint(items: &[Value]) -> [u8; 32] {
    fn hash(h: &mut Sha256, item: &Value) {
        match item {
            Value::Array(a) => {
                array(h, a);
            }
            Value::Object(o) => {
                h.update(b"{");
                for (i, (k, v)) in o.iter().sorted_unstable_by_key(|(k, _)| *k).enumerate() {
                    if i != 0 {
                        h.update(b", ");
                    }
                    serde_json::to_writer(&mut *h, k).expect("JSON key");
                    h.update(b": ");
                    hash(h, v);
                }
                h.update(b"}");
            }
            _ => serde_json::to_writer(h, item).expect("JSON value"),
        }
    }
    fn array(h: &mut Sha256, items: &[Value]) {
        h.update(b"[");
        for (i, v) in items.iter().enumerate() {
            if i != 0 {
                h.update(b", ");
            }
            hash(h, v);
        }
        h.update(b"]");
    }
    let mut h = Sha256::new();
    array(&mut h, items);
    h.finalize().into()
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Usage {
    count: usize,
    tokens: u64,
    prefix: [u8; 32],
    request: [u8; 32],
}

#[derive(Clone, Copy)]
pub(crate) struct LocalContext {
    overhead: u64,
    request: [u8; 32],
}
impl LocalContext {
    pub fn new(model: &str, instructions: &str, runner: &str, tools: &Value) -> Self {
        let mut h = Sha256::new();
        serde_json::to_writer(&mut h, &(model, "openai-responses", instructions, runner))
            .expect("request identity");
        h.update(fingerprint(std::slice::from_ref(tools)));
        let mut overhead =
            (instructions.chars().count() as u64).div_ceil(4) + chars(tools).div_ceil(4);
        if !runner.is_empty() {
            overhead += chars(&super::message("developer", runner)).div_ceil(4);
        }
        Self {
            overhead,
            request: h.finalize().into(),
        }
    }
    pub fn checkpoint(self, items: &[Value], tokens: u64) -> Usage {
        Usage {
            count: items.len(),
            tokens,
            prefix: fingerprint(items),
            request: self.request,
        }
    }
    pub fn size(self, items: &[Value], usage: Option<Usage>) -> u64 {
        if let Some(u) = usage
            && u.tokens > 0
            && u.request == self.request
            && u.count <= items.len()
            && u.prefix == fingerprint(&items[..u.count])
        {
            return u.tokens.saturating_add(tokens(&items[u.count..]));
        }
        self.overhead + tokens(items)
    }
}
