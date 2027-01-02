//! Session discovery, exclusive access and transcript persistence.
use super::{
    Fallback, Meta, Mode, Session, ToolPairs, Transcript,
    compaction::{Plan, Policy},
    document,
};
use crate::{now, storage::replace};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

fn read_items(path: &Path) -> Result<Vec<Value>> {
    parse_items(&document::read(path)?)
}
pub(super) fn parse_items(bytes: &[u8]) -> Result<Vec<Value>> {
    Ok(parse_document(bytes)?.0)
}
fn parse_document(bytes: &[u8]) -> Result<(Vec<Value>, bool)> {
    let mut data: Value = serde_json::from_slice(bytes)?;
    let pending = data["pending_tools"] == true;
    if data.is_object() {
        data = data["items"].take()
    }
    let Value::Array(items) = data else {
        anyhow::bail!("Expected items array")
    };
    ensure!(items.iter().all(Value::is_object), "Expected objects");
    super::images::validate(&items)?;
    Ok((items, pending))
}

pub(super) fn load_transcript(dir: &Path) -> Result<Transcript> {
    use sha2::{Digest, Sha256};
    let recovery = dir.join("last_good.json");
    let live = document::read(dir.join("transcript.json"))
        .ok()
        .and_then(|bytes| {
            let items = parse_items(&bytes).ok()?;
            Some((items, Sha256::digest(bytes).into()))
        });
    let pending = super::pending::recover(dir, live.as_ref().map(|(items, _)| items.as_slice()))?;
    let (mut items, fingerprint, fallback) = if let Some(batch) = pending {
        (batch.items, live.map(|(_, hash)| hash), batch.fallback)
    } else if let Some((items, hash)) = live {
        // Both files normally have identical bytes. Only parse the second
        // one when it can provide an independent recovery prefix.
        let good = document::changed(&recovery, Some(hash), None)
            .ok()
            .flatten()
            .and_then(|bytes| parse_document(&bytes).ok());
        match good {
            // Only the private file can mark an unfinished batch. The live
            // file is the previous input or an edit that was never merged.
            Some((pending, true)) => (pending, Some(hash), None),
            Some((good, false)) if good != items => (items, Some(hash), Some(good)),
            _ => (items, Some(hash), None),
        }
    } else {
        (read_items(&recovery)?, None, None)
    };
    ToolPairs::repair(&mut items);
    let saved_len = items.len();
    let fallback = fallback.map(|mut good| {
        ToolPairs::repair(&mut good);
        Fallback {
            prefix: Arc::new(good),
            tail: saved_len,
        }
    });
    Ok(Transcript {
        items: Arc::new(items),
        fingerprint,
        saved_len,
        fallback,
        anchor: None,
        mirrored: false,
        cache: None,
    })
}

impl Session {
    /// Create a new locked session or resume an existing one in `cwd`.
    pub fn open(
        home: &Path,
        cwd: &Path,
        mode: Mode,
        model: String,
        effort: String,
        resume: Option<&str>,
    ) -> Result<Self> {
        let config = crate::storage::read_config(home)?;
        let has_config = config.is_some();
        let cfg = config.unwrap_or_else(|| serde_json::json!({}));
        let mut meta = if let Some(prefix) = resume {
            super::discovery::find(home, cwd, prefix)?
        } else {
            Meta {
                id: Uuid::new_v4().to_string(),
                forked_from: None,
                title: String::new(),
                cwd: cwd.into(),
                mode,
                model,
                effort,
                updated: now() * 1000,
                started: now(),
                models: Default::default(),
                calls: 0,
                input: 0,
                cached: 0,
                output: 0,
                context: 0,
                compaction_usage: None,
                cost: 0.,
                cost_unknown: false,
                compaction: Policy::load(&cfg)?,
                clean: None,
                clean_context: None,
                clean_tool: None,
                code_mode: None,
            }
        };
        let dir = home.join("sessions").join(&meta.id);
        if resume.is_none() {
            fs::create_dir_all(&dir)?;
        }
        #[cfg(windows)]
        let gate = super::discovery::move_gate(home, false)?;
        let guard = super::discovery::lock_session(&dir)?;
        #[cfg(windows)]
        drop(gate);
        // A browser may have renamed or removed this session since discovery.
        if resume.is_some() {
            meta = super::discovery::metadata(&dir, Some(cwd)).context("Session changed")?;
        }
        fs::create_dir_all(dir.join("outputs"))?;
        meta.models = super::models::Models::load(&cfg)?;
        // With no config file, preserve the session's pinned policy. An
        // existing file is authoritative even after removing its override.
        if resume.is_some() && has_config {
            meta.compaction = Policy::load(&cfg)?;
        }
        if meta.mode == Mode::Api {
            if meta.clean.is_some() {
                meta.clean_context.get_or_insert(meta.context);
            }
            meta.context = meta.clean_context.unwrap_or(0);
        }
        let transcript = if resume.is_some()
            && meta.mode == Mode::Local
            && (dir.join("transcript.json").exists()
                || dir.join("last_good.json").exists()
                || dir.join(super::pending::FILE).exists())
        {
            load_transcript(&dir)?
        } else {
            Transcript::default()
        };
        Ok(Self {
            dir,
            previous: meta.clean.clone(),
            tool: None,
            meta,
            lock: Arc::new(super::SessionLock(guard, Default::default())),
            snapshot_timeouts: Default::default(),
            transcript,
            transcript_edits: 0,
        })
    }
    // Both JSONL files share the timestamp envelope. Only the blocking task
    // owns the payload during serialization. Return its buffers after flush.
    pub(super) async fn append<T: Serialize + Send + 'static>(
        &self,
        file: &str,
        content: T,
    ) -> Result<T> {
        super::EventLog {
            path: self.dir.join(file),
            lock: self.lock.clone(),
        }
        .append(content)
        .await
    }

    pub(crate) fn event_log(&self) -> super::EventLog {
        super::EventLog {
            path: self.dir.join("events.jsonl"),
            lock: self.lock.clone(),
        }
    }
}

impl super::EventLog {
    async fn append<T: Serialize + Send + 'static>(self, content: T) -> Result<T> {
        #[derive(Serialize)]
        struct Record<T> {
            ts: u64,
            #[serde(flatten)]
            content: T,
        }
        let row = Record { ts: now(), content };
        tokio::task::spawn_blocking(move || {
            // Multiple supervisors can finish during a foreground append. One
            // JSON line may span several writes, so O_APPEND alone is not enough.
            let _guard = self.lock.1.lock().expect("session journal");
            let path = self.path;
            let file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, &row)?;
            writeln!(writer)?;
            writer.flush()?;
            Ok(row.content)
        })
        .await?
    }

    pub(crate) async fn background(self, data: Value) -> Result<()> {
        self.record("notebook_job", data).await
    }

    pub(crate) async fn record<T: Serialize + Send + 'static>(
        self,
        kind: &'static str,
        data: T,
    ) -> Result<()> {
        #[derive(Serialize)]
        struct Background<T> {
            kind: &'static str,
            data: T,
        }
        self.append(Background { kind, data }).await?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Save {
    Complete,
    BeforeTools,
    AfterTools,
}

impl Transcript {
    fn stage(
        self,
        dir: &Path,
        save: Save,
    ) -> Result<(document::Checkpoint, Option<Arc<document::Mirror>>)> {
        use document::Checkpoint;
        if matches!(save, Save::BeforeTools) {
            let pending = super::pending::stage(dir, &self)?;
            return Ok((Checkpoint::Pending(pending), None));
        }
        let retain = matches!(save, Save::AfterTools);
        if self.fallback.is_none() && (retain || self.cache.is_some()) {
            let (stage, cache) = Checkpoint::append(dir, &self.items, self.cache)?;
            return Ok((stage, cache.filter(|_| retain)));
        }
        Ok((
            Checkpoint::stage(dir, &self.items, self.fallback.as_ref())?,
            None,
        ))
    }
}

impl Session {
    pub(crate) async fn commit_summary(
        &mut self,
        plan: Plan,
        notes: Vec<String>,
    ) -> Result<PathBuf> {
        let snapshot = Arc::clone(&self.transcript.items);
        let dir = self.dir.clone();
        let (archive, new) = tokio::task::spawn_blocking(move || -> Result<_> {
            let path = dir.join("transcript.json");
            let archive = dir.join(format!("outputs/compaction-{}.json", Uuid::new_v4()));
            let bytes = document::read(path)?;
            let archived = parse_items(&bytes)?;
            ensure!(
                archived == *snapshot,
                "Transcript changed during compaction"
            );
            let new = plan.finish(archived, notes)?;
            replace(&archive, |f| Ok(f.write_all(&bytes)?))?;
            Ok((archive, new))
        })
        .await??;
        ensure!(
            self.edits().await?.is_none(),
            "Transcript changed during archive"
        );
        self.transcript.adopt(new);
        self.meta.compaction_usage = None;
        self.save().await?;
        Ok(archive)
    }

    /// Delete an item from an idle local session, including the other half of a
    /// tool exchange. Reject stale views and keep provider rollback intact.
    pub async fn remove_context_item(&mut self, index: usize, revision: [u8; 32]) -> Result<()> {
        ensure!(
            self.meta.mode == Mode::Local,
            "Server-managed context is read-only"
        );
        let t = &self.transcript;
        ensure!(
            t.saved_len == t.items.len() && t.fingerprint == Some(revision),
            "Context changed. Reload before deleting."
        );
        let item = t.items.get(index).context("Missing context item")?;
        let pair = item["call_id"].as_str().map(String::from);
        let items = t.items.clone();
        let mut next = t.clone();
        let dir = self.dir.clone();
        let (mut next, checkpoint) = crate::runtime::cpu(move || -> Result<_> {
            // Crash recovery may have repaired the live JSON or replayed a
            // pending tool batch. Never apply a disk index to different items.
            ensure!(
                read_items(&dir.join("transcript.json"))? == *items,
                "Saved and active context differ. Finish recovery before deleting."
            );
            let edited: Vec<_> = items
                .iter()
                .enumerate()
                .filter(|(i, v)| {
                    *i != index && !pair.as_ref().is_some_and(|id| v["call_id"] == *id)
                })
                .map(|(_, v)| v.clone())
                .collect();
            ensure!(ToolPairs::valid(edited.iter()), "Unpaired tool history");
            next.adopt(edited);
            let stage = document::Checkpoint::stage(&dir, &next.items, next.fallback.as_ref())?;
            Ok((next, stage))
        })
        .await??;
        let dir = self.dir.clone();
        let guard = self.lock.clone();
        next.fingerprint = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            ensure!(
                document::changed(&dir.join("transcript.json"), Some(revision), None)?.is_none(),
                "The transcript changed on disk. Reopen the session."
            );
            checkpoint.commit(&dir)
        })
        .await??;
        next.mirrored = false;
        self.transcript = next;
        Ok(())
    }

    /// Check for and validate external edits to `transcript.json` in local mode.
    pub async fn edits(&mut self) -> Result<Option<&'static str>> {
        if self.meta.mode == Mode::Api {
            return Ok(None);
        }
        let path = self.dir.join("transcript.json");
        let t = &mut self.transcript;
        let items = Arc::clone(&t.items);
        let prefix = t.saved_len;
        let saved = t.fingerprint;
        let mirror = t.cache.clone();
        let bytes =
            tokio::task::spawn_blocking(move || document::changed(&path, saved, mirror.as_deref()))
                .await?;
        let bytes = match bytes {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        match crate::runtime::cpu(move || {
            let mut v = parse_items(&bytes)?;
            if v == items[..prefix] {
                return Ok(None);
            }
            // The editor sees the last complete input, not the response running
            // this tool. Append new messages *after* that response and its
            // results. Inserting them before it invalidates encrypted reasoning.
            // Keep the same batch in the rollback prefix if the edit is rejected.
            let pending = &items[prefix..];
            let mut through = prefix;
            if pending.iter().any(|x| x["type"] == "function_call_output")
                && v.starts_with(&items[..prefix])
                && v[prefix..].iter().all(|x| {
                    x.get("type").is_none_or(|kind| kind == "message")
                        && matches!(x["role"].as_str(), Some("developer" | "user"))
                })
            {
                v.splice(prefix..prefix, pending.iter().cloned());
                through = items.len();
            }
            ensure!(
                super::ToolPairs::valid(v.iter().chain(&items[through..])),
                "Unpaired tool history"
            );
            Ok(Some((v, through)))
        })
        .await?
        {
            Ok(Some((v, through))) => {
                t.saved_len = through;
                t.adopt(v);
                self.transcript_edits += 1;
                Ok(Some("Loaded edited transcript"))
            }
            Ok(None) => Ok(None),
            Err(e) if e.is::<super::images::InvalidImage>() => Ok(Some(
                "Invalid transcript image. Restored previous items. Check that the image was saved successfully and include nonempty base64 data matching the MIME type.",
            )),
            Err(_) => Ok(Some(
                "Invalid transcript; keep or remove each tool call and its output together. Restored previous items.",
            )),
        }
    }
    /// Atomically persist session metadata and local transcript state to disk.
    pub async fn save(&mut self) -> Result<()> {
        self.save_state(Save::Complete).await
    }

    // Persist a local preference without committing stale transcript content
    // or changing a clean API response boundary.
    pub(crate) async fn set_code_mode(&mut self, mode: crate::shell::ToolMode) -> Result<()> {
        let mut meta = self.meta.clone();
        meta.code_mode = Some(mode);
        let path = self.dir.join("session.json");
        let lock = Arc::clone(&self.lock);
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            crate::atomic(&path, &meta)
        })
        .await??;
        self.meta.code_mode = Some(mode);
        Ok(())
    }

    pub(crate) fn release_tool_cache(&mut self) {
        self.transcript.cache = None;
    }

    pub(crate) async fn save_before_tools(&mut self) -> Result<()> {
        self.save_state(Save::BeforeTools).await
    }

    pub(crate) async fn save_after_tools(&mut self) -> Result<()> {
        self.save_state(Save::AfterTools).await
    }

    async fn save_state(&mut self, save: Save) -> Result<()> {
        self.meta.updated = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let meta = serde_json::to_vec_pretty(&self.meta)?;
        let dir = self.dir.clone();
        let t = &mut self.transcript;
        let (checkpoint, cache) = if self.meta.mode == Mode::Local {
            let snapshot = t.clone();
            // A pending save still needs its base for the subsequent edit
            // check. Otherwise transfer ownership to the staging job.
            if !matches!(save, Save::BeforeTools) {
                t.cache = None;
            }
            let dir = dir.clone();
            let (stage, cache) = crate::runtime::cpu(move || snapshot.stage(&dir, save)).await??;
            (Some(stage), cache)
        } else {
            (None, None)
        };
        // No CPU permit during fsync and rename. Keep the session lock
        // through publication even if the caller stops waiting.
        let guard = Arc::clone(&self.lock);
        let published = tokio::task::spawn_blocking(move || -> Result<_> {
            let _guard = guard;
            let fingerprint = match checkpoint {
                Some(c) => c.commit(&dir)?,
                None => None,
            };
            replace(&dir.join("session.json"), |f| Ok(f.write_all(&meta)?))?;
            Ok(fingerprint)
        })
        .await??;
        if let Some(hash) = published {
            t.cache = cache;
            t.mirrored = t.fallback.is_none();
            t.fingerprint = Some(hash);
            t.saved_len = t.items.len();
        }
        Ok(())
    }
}
