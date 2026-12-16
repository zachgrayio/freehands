//! Session discovery, exclusive access, journal writes and transcript persistence.
use super::{
    Meta, Mode, Session, Transcript,
    compaction::{Plan, Policy},
};
use crate::{atomic, lock, now};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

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
        match crate::runtime::cpu(move || {
            let v = parse_items(&bytes)?;
            if v == items[..prefix] {
                return Ok(None);
            }
            // The tool that wrote the edit may have its result only in the unsaved tail.
            ensure!(
                super::ToolPairs::valid(v.iter().chain(&items[prefix..])),
                "Unpaired tool history"
            );
            Ok(Some(v))
        })
        .await?
        {
            Ok(Some(v)) => {
                t.adopt(v);
                Ok(Some("Loaded edited transcript"))
            }
            Ok(None) => Ok(None),
            Err(_) => Ok(Some(
                "Invalid transcript; retain matching tool calls and outputs, including active calls. Restored previous items.",
            )),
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
                crate::runtime::cpu(move || -> Result<_> {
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
                crate::storage::replace(&dir.join("last_good.json"), |f| Ok(f.write_all(stable)?))?;
                crate::storage::replace(&dir.join("transcript.json"), |f| Ok(f.write_all(&data)?))?;
            }
            atomic(&dir.join("session.json"), &m)
        })
        .await??;
        t.saved_len = t.items.len();
        Ok(())
    }
}
