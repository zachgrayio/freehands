//! Session discovery, exclusive access and transcript persistence.
use super::{
    Fallback, Meta, Mode, Session, ToolPairs, Transcript,
    compaction::{Plan, Policy},
    document,
};
use crate::{lock, now, storage::replace};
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
    Ok((items, pending))
}

fn load_transcript(dir: &Path) -> Result<Transcript> {
    use sha2::{Digest, Sha256};
    let recovery = dir.join("last_good.json");
    let live = fs::read(dir.join("transcript.json"))
        .ok()
        .and_then(|bytes| {
            let items = parse_items(&bytes).ok()?;
            Some((items, Sha256::digest(bytes).into()))
        });
    let (mut items, fingerprint, fallback) = if let Some((items, hash)) = live {
        // Both files normally have identical bytes. Only parse the second
        // one when it can provide an independent recovery prefix.
        let good = document::changed(&recovery, Some(hash))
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
        checkpoint: None,
    })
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
        let transcript = if resume.is_some()
            && meta.mode == Mode::Local
            && (dir.join("transcript.json").exists() || dir.join("last_good.json").exists())
        {
            load_transcript(&dir)?
        } else {
            Transcript::default()
        };
        Ok(Self {
            dir,
            previous: meta.clean.clone(),
            meta,
            lock: Arc::new(guard),
            transcript,
        })
    }
    // Both JSONL files share the timestamp envelope. Only the blocking task
    // owns the payload during serialization. Return its buffers after flush.
    pub(super) async fn append<T: Serialize + Send + 'static>(
        &self,
        file: &str,
        content: T,
    ) -> Result<T> {
        #[derive(Serialize)]
        struct Record<T> {
            ts: u64,
            #[serde(flatten)]
            content: T,
        }
        let row = Record { ts: now(), content };
        let path = self.dir.join(file);
        let guard = Arc::clone(&self.lock);
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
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
            fs::copy(path, &archive)?;
            let archived = read_items(&archive)?;
            ensure!(
                archived == *snapshot,
                "Transcript changed during compaction"
            );
            Ok((archive, plan.finish(archived, &notes)?))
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
        let t = &mut self.transcript;
        let items = Arc::clone(&t.items);
        let prefix = t.saved_len;
        let saved = t.fingerprint;
        let bytes = tokio::task::spawn_blocking(move || document::changed(&path, saved)).await?;
        let bytes = match bytes {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        match crate::runtime::cpu(move || {
            let v = parse_items(&bytes)?;
            if v == items[..prefix] {
                return Ok(None);
            }
            // Check the edited prefix and the in-memory tool batch as one history.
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
                "Invalid transcript; keep or remove each tool call and its output together. Restored previous items.",
            )),
        }
    }
    pub async fn save(&mut self) -> Result<()> {
        self.save_state(false).await
    }

    pub(crate) async fn save_before_tools(&mut self) -> Result<()> {
        self.save_state(true).await
    }

    async fn save_state(&mut self, pending_tools: bool) -> Result<()> {
        self.meta.updated = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let meta = serde_json::to_vec_pretty(&self.meta)?;
        let dir = self.dir.clone();
        let t = &mut self.transcript;
        let checkpoint = if self.meta.mode == Mode::Local {
            let items = Arc::clone(&t.items);
            let fallback = t.fallback.clone();
            let dir = dir.clone();
            Some(
                crate::runtime::cpu(move || {
                    if pending_tools {
                        document::Checkpoint::pending(&dir, &items)
                    } else {
                        document::Checkpoint::stage(&dir, &items, fallback.as_ref())
                    }
                })
                .await??,
            )
        } else {
            None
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
            t.fingerprint = Some(hash);
            t.saved_len = t.items.len();
        }
        Ok(())
    }
}
