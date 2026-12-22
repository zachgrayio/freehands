//! Branch a conversation without taking the active writer's session lock.
use super::{Meta, Mode, Session, discovery, document, journal, pending, store};
use crate::storage::{self, LockGuard};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
};
use uuid::Uuid;

// The live transcript is editable, and a turn can span many saves. Pin the
// private, atomically replaced files before the first append. The journal is
// append-only, so only its byte position needs to be pinned. TempDir removes
// the checkpoint on return, error or cancellation. Never link into a child.
#[derive(Serialize, Deserialize)]
struct Boundary {
    meta: Meta,
    journal_len: u64,
    outputs: Option<std::collections::HashSet<String>>,
}

fn regular(path: &Path) -> Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(m) => {
            ensure!(m.is_file(), "Expected a regular file: {}", path.display());
            Ok(Some(m))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn journal_len(dir: &Path) -> Result<u64> {
    Ok(regular(&dir.join(journal::JOURNAL))?.map_or(0, |m| m.len()))
}

const PREFIX: &str = ".fork-turn-";

// A crashed process can leave its temporary directory behind. Only trust a
// boundary while its writer still owns the short-lived lease.
pub(crate) struct TurnBoundary {
    _lease: LockGuard,
    _stage: tempfile::TempDir,
}
impl Session {
    pub(crate) async fn fork_boundary(&self) -> Result<TurnBoundary> {
        let dir = self.dir.clone();
        let meta = self.meta.clone();
        let guard = self.lock.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let stage = tempfile::Builder::new().prefix(PREFIX).tempdir_in(&dir)?;
            if meta.mode == Mode::Local {
                for name in ["last_good.json", pending::FILE] {
                    let src = dir.join(name);
                    if regular(&src)?.is_some() {
                        let dst = stage.path().join(name);
                        if fs::hard_link(&src, &dst).is_err() {
                            fs::copy(src, dst)?;
                        }
                    }
                }
                // Older sessions may have only the editable file.
                if !stage.path().join("last_good.json").exists()
                    && regular(&dir.join("transcript.json"))?.is_some()
                {
                    fs::copy(
                        dir.join("transcript.json"),
                        stage.path().join("transcript.json"),
                    )?;
                }
            }
            let lease = LockGuard(storage::lock(&stage.path().join("lease"))?);
            let outputs = fs::read_dir(dir.join("outputs"))?
                .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                .collect::<Result<_>>()?;
            let boundary = Boundary {
                outputs: Some(outputs),
                meta,
                journal_len: journal_len(&dir)?,
            };
            storage::atomic(&stage.path().join("boundary.json"), &boundary)?;
            Ok(TurnBoundary {
                _lease: lease,
                _stage: stage,
            })
        })
        .await?
    }

    /// Start an independent conversation in the source workspace. This is a
    /// blocking operation: call on a blocking worker, just like `open`.
    pub fn fork(home: &Path, prefix: &str) -> Result<Self> {
        let source = super::resolve(home, prefix)?;
        let sessions = home.join("sessions");
        let dir = sessions.join(&source.id);
        let dest = tempfile::Builder::new()
            .prefix(".fork-")
            .tempdir_in(&sessions)?;
        let stage = dest.path();
        let lock = storage::try_lock(&dir.join("session.lock"))?.map(LockGuard);
        let live = lock.is_none();
        let marker = if live { active(&dir)? } else { None };
        let base = marker.as_deref().unwrap_or(&dir);
        let Boundary {
            mut meta,
            journal_len: through,
            outputs,
        } = if marker.is_some() {
            let path = base.join("boundary.json");
            regular(&path)?.context("Turn changed; retry fork")?;
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            Boundary {
                outputs: None,
                meta: discovery::metadata(&dir, None).context("Session changed")?,
                journal_len: journal_len(&dir)?,
            }
        };
        ensure!(
            meta.id == source.id && meta.cwd == source.cwd,
            "Session changed; retry fork"
        );
        ensure!(
            meta.cwd.is_absolute() && meta.cwd.is_dir(),
            "Session folder unavailable: {}",
            meta.cwd.display()
        );
        let id = Uuid::new_v4().to_string();
        let target = sessions.join(&id);
        let paths = Paths {
            source: &dir,
            target: &target,
        };
        if meta.mode == Mode::Local {
            let mut present = false;
            for file in ["transcript.json", "last_good.json", pending::FILE] {
                present |= regular(&base.join(file))?.is_some();
            }
            if present {
                let mut t = store::load_transcript(base)?;
                paths.relocate(std::sync::Arc::make_mut(&mut t.items).as_mut_slice());
                if let Some(old) = &mut t.fallback {
                    paths.relocate(std::sync::Arc::make_mut(&mut old.prefix).as_mut_slice());
                }
                document::Checkpoint::stage(stage, &t.items, t.fallback.as_ref())?.commit(stage)?;
            } else {
                ensure!(meta.calls == 0, "Missing saved transcript");
            }
        } else {
            meta.context = meta.clean_context.unwrap_or(meta.context);
        }
        paths.journal(stage, through)?;
        copy_outputs(&dir, stage, outputs.as_ref())?;
        // Don't publish a mixed snapshot across a turn transition, relocation
        // or deletion. An idle worker can start and finish during a long copy.
        if live {
            ensure!(
                active(&dir)? == marker
                    && (marker.is_some()
                        || (discovery::metadata(&dir, None)
                            .is_some_and(|m| m.updated == meta.updated && m.cwd == meta.cwd)
                            && journal_len(&dir)? == through)),
                "Source session changed; retry fork"
            );
        }
        meta.forked_from = Some(source.id);
        meta.id = id.clone();
        meta.title = format!(
            "{} (fork)",
            if source.title.is_empty() {
                "(untitled)"
            } else {
                &source.title
            }
        );
        meta.started = crate::now();
        meta.updated = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64;
        meta.calls = 0;
        meta.input = 0;
        meta.cached = 0;
        meta.output = 0;
        meta.cost = 0.;
        meta.cost_unknown = false;
        storage::atomic(&stage.join("session.json"), &meta)?;
        fs::rename(stage, &target)?;
        Self::open(
            home,
            &meta.cwd,
            meta.mode,
            meta.model,
            meta.effort,
            Some(&id),
        )
    }
}

fn active(dir: &Path) -> Result<Option<std::path::PathBuf>> {
    let mut found = None;
    for e in fs::read_dir(dir)? {
        let e = e?;
        if e.file_name().to_string_lossy().starts_with(PREFIX)
            && e.file_type()?.is_dir()
            && e.path().join("boundary.json").try_exists()?
            && regular(&e.path().join("lease"))?.is_some()
            && storage::try_lock(&e.path().join("lease"))?.is_none()
        {
            ensure!(
                found.is_none(),
                "Multiple saved turn boundaries; retry after the turn"
            );
            found = Some(e.path());
        }
    }
    Ok(found)
}

struct Paths<'a> {
    source: &'a Path,
    target: &'a Path,
}
impl Paths<'_> {
    fn output(&self, value: &mut serde_json::Value) {
        if let serde_json::Value::String(text) = value {
            let path =
                |dir: &Path| format!("truncated; full output: {}", dir.join("outputs").display());
            if text.contains("truncated; full output: ") {
                *text = text.replace(&path(self.source), &path(self.target));
            }
        }
    }
    fn relocate(&self, items: &mut [serde_json::Value]) {
        for item in items {
            if item["type"] == "function_call_output"
                && let Some(value) = item.get_mut("output")
            {
                self.output(value);
            }
        }
    }
    fn journal(&self, stage: &Path, bytes: u64) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        let mut input = BufReader::new(File::open(self.source.join(journal::JOURNAL))?.take(bytes));
        let mut out = BufWriter::new(File::create_new(stage.join(journal::JOURNAL))?);
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = input
                .by_ref()
                .take(journal::MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            ensure!(n <= journal::MAX_LINE, "Journal entry too large");
            let mut row: serde_json::Value =
                serde_json::from_slice(&line).context("Incomplete journal; retry fork")?;
            if row["role"] == "tool"
                && let Some(value) = row.get_mut("output")
            {
                self.output(value);
            }
            serde_json::to_writer(&mut out, &row)?;
            writeln!(out)?;
        }
        ensure!(input.into_inner().limit() == 0, "Session journal changed");
        out.flush()?;
        Ok(())
    }
}

fn copy_outputs(
    dir: &Path,
    stage: &Path,
    saved: Option<&std::collections::HashSet<String>>,
) -> Result<()> {
    let from = dir.join("outputs");
    let to = stage.join("outputs");
    fs::create_dir(&to)?;
    if !from.try_exists()? {
        return Ok(());
    }
    ensure!(
        from.symlink_metadata()?.is_dir(),
        "Expected outputs directory"
    );
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let path = to.join(&name);
        let text = name.to_string_lossy();
        if saved.is_some_and(|names| !names.contains(text.as_ref())) {
            continue;
        }
        if text.starts_with("diff-") && text.ends_with(".patch") {
            // Preserve patch displays but never grant undo against another session.
            let mut input = BufReader::new(File::open(entry.path())?);
            let mut header = String::new();
            input.read_line(&mut header)?;
            if header.starts_with('[') {
                let (summary, _): (String, serde::de::IgnoredAny) = serde_json::from_str(&header)?;
                header = format!("{}\n", serde_json::to_string(&(summary, ()))?);
            }
            let mut file = File::create_new(path)?;
            file.write_all(header.as_bytes())?;
            std::io::copy(&mut input, &mut file)?;
        } else {
            fs::copy(entry.path(), path)?;
        }
    }
    Ok(())
}
