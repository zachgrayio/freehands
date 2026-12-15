use crate::{
    atomic,
    compaction::{self, Plan, Policy},
    lock, now,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Write;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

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
    measured: bool,
    pub cost: f64,
    #[serde(default)]
    pub cost_unknown: bool,
    #[serde(default)]
    pub compaction: Policy,
    // Only a completed, tool-free boundary can be resumed after a crash.
    clean: Option<String>,
    #[serde(default)]
    clean_context: Option<u64>,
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

pub fn list(home: &Path, cwd: &Path) -> Result<Vec<Meta>> {
    let dir = home.join("sessions");
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut rows = vec![];
    for e in fs::read_dir(dir)?.flatten() {
        if let Ok(f) = fs::read(e.path().join("session.json"))
            && let Ok(m) = serde_json::from_slice::<Meta>(&f)
            && m.cwd == cwd
            && e.file_name() == m.id.as_str()
        {
            rows.push(m)
        }
    }
    rows.sort_by_key(|m| std::cmp::Reverse(m.updated));
    Ok(rows)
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
        let mut open = vec![];
        let mut answered = HashSet::new();
        for v in self.items.iter() {
            if let Some(id) = v["call_id"].as_str() {
                match v["type"].as_str() {
                    Some("function_call") => open.push(id.to_owned()),
                    Some("function_call_output") => {
                        answered.insert(id.to_owned());
                    }
                    _ => (),
                }
            }
        }
        for id in open {
            if !answered.contains(&id) {
                self.push(tool_output(&id, "[interrupted before completion]"))
            }
        }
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
fn read_items(path: &Path) -> Result<Vec<Value>> {
    parse_items(&fs::read(path)?)
}
fn parse_items(bytes: &[u8]) -> Result<Vec<Value>> {
    let mut data: Value = serde_json::from_slice(bytes)?;
    if data.is_object() {
        data = data["items"].take()
    }
    let Value::Array(items) = data else {
        anyhow::bail!("Expected items array")
    };
    ensure!(items.iter().all(Value::is_object), "Expected objects");
    Ok(items)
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
    pub fn open(
        home: &Path,
        cwd: &Path,
        mode: Mode,
        model: String,
        effort: String,
        resume: Option<&str>,
    ) -> Result<Self> {
        let mut meta = if let Some(prefix) = resume {
            let mut matches = list(home, cwd)?
                .into_iter()
                .filter(|m| m.id.starts_with(prefix));
            let m = matches
                .next()
                .context("No matching session in this folder")?;
            ensure!(
                prefix.is_empty() || matches.next().is_none(),
                "Ambiguous session prefix"
            );
            m
        } else {
            Meta {
                id: Uuid::new_v4().to_string(),
                cwd: cwd.into(),
                mode,
                model,
                effort,
                updated: now(),
                calls: 0,
                input: 0,
                cached: 0,
                output: 0,
                context: 0,
                measured: false,
                cost: 0.,
                cost_unknown: false,
                compaction: Policy::load(&crate::config(home)?)?,
                clean: None,
                clean_context: None,
            }
        };
        if meta.mode == Mode::Api {
            if meta.clean.is_some() {
                meta.clean_context.get_or_insert(meta.context);
            }
            meta.context = meta.clean_context.unwrap_or(0);
        }
        let dir = home.join("sessions").join(&meta.id);
        fs::create_dir_all(dir.join("outputs"))?;
        let guard = lock(&dir.join("session.lock")).context("Session already in use")?;
        let mut transcript = Transcript::default();
        if resume.is_some() && meta.mode == Mode::Local && dir.join("transcript.json").exists() {
            let path = dir.join("last_good.json");
            let items = read_items(&dir.join("transcript.json")).or_else(|_| read_items(&path))?;
            transcript.saved_len = items.len();
            transcript.items = Arc::new(items);
            if let Ok(good) = read_items(&path)
                && good != *transcript.items
            {
                transcript.fallback = Some(Arc::new(good))
            }
            transcript.repair();
        }
        Ok(Self {
            dir,
            previous: meta.clean.clone(),
            meta,
            lock: Arc::new(guard),
            transcript,
        })
    }
    pub async fn log(&self, kind: &str, data: Value) -> Result<()> {
        self.append("events", json!({"ts":now(),"kind":kind,"data":data}))
            .await
    }
    pub async fn journal(&self, role: &str, text: &str) -> Result<()> {
        self.append("journal", json!({"ts":now(),"role":role,"text":text}))
            .await
    }
    pub(crate) async fn append(&self, name: &str, v: Value) -> Result<()> {
        let path = self.dir.join(format!("{name}.jsonl"));
        let guard = self.lock.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let mut data = serde_json::to_vec(&v)?;
            data.push(b'\n');
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?
                .write_all(&data)?;
            Ok(())
        })
        .await?
    }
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
        crate::cpu(move || count.saturating_add(compaction::tokens(&items[start..]))).await
    }
    pub(crate) async fn plan(&self, keep: u64, window: u64) -> Result<Option<Plan>> {
        let snapshot = self.transcript.items.clone();
        crate::cpu(move || Plan::build(&snapshot, keep, window)).await
    }
    pub(crate) async fn commit_summary(
        &mut self,
        plan: Plan,
        notes: Vec<String>,
    ) -> Result<PathBuf> {
        let snapshot = self.transcript.items.clone();
        let dir = self.dir.clone();
        let (archive, new) = tokio::task::spawn_blocking(move || -> Result<_> {
            let new = plan.finish(&snapshot, &notes)?;
            let path = dir.join("transcript.json");
            let archive = dir.join(format!("outputs/compaction-{}.json", Uuid::new_v4()));
            fs::copy(path, &archive)?;
            ensure!(
                read_items(&archive)? == *snapshot,
                "Transcript changed during compaction"
            );
            Ok((archive, new))
        })
        .await??;
        ensure!(
            self.edits().await?.is_none(),
            "Transcript changed during archive"
        );
        self.transcript.adopt(new);
        self.meta.context = self.context_size().await?;
        self.meta.measured = false;
        self.save().await?;
        Ok(archive)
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
    pub async fn edits(&mut self) -> Result<Option<&'static str>> {
        if self.meta.mode == Mode::Api {
            return Ok(None);
        }
        let path = self.dir.join("transcript.json");
        let bytes = match tokio::fs::read(path).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let t = &mut self.transcript;
        let items = t.items.clone();
        let prefix = t.saved_len;
        match crate::cpu(move || parse_items(&bytes).map(|v| (v != items[..prefix]).then_some(v)))
            .await?
        {
            Ok(Some(v)) => {
                t.adopt(v);
                Ok(Some("Loaded edited transcript"))
            }
            Ok(None) => Ok(None),
            Err(_) => Ok(Some("Invalid transcript; retaining previous items")),
        }
    }
    pub async fn save(&mut self) -> Result<()> {
        self.meta.updated = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let m = self.meta.clone();
        let dir = self.dir.clone();
        let t = &mut self.transcript;
        let encoded = if m.mode == Mode::Local {
            let items = t.items.clone();
            let fallback = t.fallback.clone();
            Some(
                crate::cpu(move || -> Result<_> {
                    #[derive(Serialize)]
                    struct Document<'a> {
                        items: &'a [Value],
                    }
                    let encode = |items: &[Value]| serde_json::to_vec_pretty(&Document { items });
                    let data = encode(&items)?;
                    let good = fallback.map(|v| encode(&v)).transpose()?;
                    Ok((data, good))
                })
                .await??,
            )
        } else {
            None
        };
        // Aborting the async owner cannot abort a write already in flight.
        // Keep exclusive access until the last rename is complete.
        let guard = self.lock.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let _guard = guard;
            if let Some((data, good)) = encoded {
                let stable = good.as_deref().unwrap_or(&data);
                crate::replace(&dir.join("last_good.json"), |f| Ok(f.write_all(stable)?))?;
                crate::replace(&dir.join("transcript.json"), |f| Ok(f.write_all(&data)?))?;
            }
            atomic(&dir.join("session.json"), &m)
        })
        .await??;
        t.saved_len = t.items.len();
        Ok(())
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;
    fn local(home: &Path) -> Session {
        Session::open(home, home, Mode::Local, "model".into(), "low".into(), None).unwrap()
    }
    #[tokio::test]
    async fn usage_tracks_appends_but_not_edits_or_model_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = local(dir.path());
        s.push(message("user", "input"));
        s.meta
            .account(&json!({"input_tokens":90000,"output_tokens":10000}));
        s.accept("id", &[message("assistant", "done")], true);
        assert_eq!(s.meta.context, 90000);
        let before = 90000 + compaction::tokens(&[message("assistant", "done")]);
        assert_eq!(s.context_size().await.unwrap(), before);
        s.push(message("user", "next"));
        assert!(s.context_size().await.unwrap() > before);
        s.save().await.unwrap();
        s.meta.model = "other".into();
        assert!(s.context_size().await.unwrap() < 1000);
        s.meta.model = "model".into();
        atomic(
            &s.dir.join("transcript.json"),
            &json!([message("user", "edited")]),
        )
        .unwrap();
        s.edits().await.unwrap();
        assert!(s.context_size().await.unwrap() < 1000);
    }
    #[tokio::test]
    async fn missing_usage_does_not_move_the_measured_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = local(dir.path());
        s.push(message("user", "hello"));
        s.meta.account(&json!({"input_tokens":70000}));
        s.accept("one", &[message("assistant", "ok")], true);
        s.push(message("user", "next"));
        s.meta.account(&Value::Null);
        s.accept("two", &[message("assistant", "reply")], true);
        assert_eq!(s.meta.context, 70000);
        assert_eq!(
            s.context_size().await.unwrap(),
            compaction::tokens(&s.transcript.items)
        );
    }
    #[tokio::test]
    async fn config_pinned_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        atomic(
            &path,
            &json!({"compaction":{"enabled":true,"reserve_tokens":123}}),
        )
        .unwrap();
        let mut s = local(dir.path());
        s.save().await.unwrap();
        drop(s);
        fs::remove_file(path).unwrap();
        let resumed = Session::open(
            dir.path(),
            dir.path(),
            Mode::Local,
            "".into(),
            "".into(),
            Some(""),
        )
        .unwrap();
        assert!(resumed.meta.compaction.enabled);
        assert_eq!(resumed.meta.compaction.reserve_tokens, 123);
    }
}
