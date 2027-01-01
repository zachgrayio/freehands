//! Pre-tool checkpoint. Retain the batch until *both* final files are published,
//! even for an unmirrored prefix that requires a full snapshot.
use super::{ToolPairs, document::Fingerprint};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::Path,
};
use tempfile::NamedTempFile;

pub(super) const FILE: &str = "pending.json";

#[derive(Serialize, Deserialize)]
struct Batch<T> {
    version: u8,
    base: Option<Fingerprint>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    full: bool,
    through: usize,
    // A second batch can start on a pending steer before the server has
    // validated a local edit. The two saved prefixes can have different lengths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollback_through: Option<usize>,
    items: T,
}

pub(super) fn stage(dir: &Path, t: &super::Transcript) -> Result<NamedTempFile> {
    let through = t.saved_len;
    let items = t.items.as_slice();
    let mirrored = t.fingerprint.filter(|_| t.mirrored);
    let rollback_through = t
        .fallback
        .as_ref()
        .map(|f| f.prefix.len() + (through - f.tail));
    let base = match fs::File::open(dir.join("last_good.json")) {
        Ok(mut file) => Some(super::document::fingerprint(&mut file, t.cache.as_deref())?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    // An accepted edit can still differ from the last rollback prefix. Never
    // append the current response to that older prefix on recovery.
    ensure!(
        rollback_through.is_none() || base.is_some(),
        "Missing rollback checkpoint"
    );
    let full = rollback_through.is_some() || mirrored.is_none() || mirrored != base;
    let mut tmp = NamedTempFile::new_in(dir)?;
    let mut out = BufWriter::new(tmp.as_file_mut());
    serde_json::to_writer(
        &mut out,
        &Batch {
            version: if rollback_through.is_some() { 2 } else { 1 },
            rollback_through,
            base,
            through,
            full,
            items: if full { items } else { &items[through..] },
        },
    )?;
    out.flush()?;
    drop(out);
    Ok(tmp)
}

pub(super) fn clear(dir: &Path) -> Result<()> {
    match fs::remove_file(dir.join(FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

// The recovery file is published before the live file. If the process died
// between renames, the completed private history wins over the old live input.
pub(super) struct Recovered {
    pub items: Vec<Value>,
    pub fallback: Option<Vec<Value>>,
}
impl Recovered {
    fn single(items: Vec<Value>) -> Self {
        Self {
            items,
            fallback: None,
        }
    }
}

pub(super) fn recover(dir: &Path, live: Option<&[Value]>) -> Result<Option<Recovered>> {
    let bytes = match super::document::read(dir.join(FILE)) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let batch: Batch<Vec<Value>> =
        serde_json::from_slice(&bytes).context("Invalid pending checkpoint")?;
    super::images::validate(&batch.items)?;
    let suffix = if batch.full {
        batch
            .items
            .get(batch.through..)
            .context("Invalid pending boundary")?
    } else {
        ensure!(batch.base.is_some(), "Missing pending base");
        &batch.items[..]
    };
    ensure!(
        match (batch.version, batch.rollback_through) {
            (1, None) => true,
            (2, Some(_)) => batch.full && batch.base.is_some(),
            _ => false,
        } && batch.items.iter().all(Value::is_object)
            && suffix.iter().any(|i| i["type"] == "function_call")
            && suffix.iter().all(|i| i["type"] != "function_call_output"),
        "Unsupported or invalid pending checkpoint"
    );
    let good = match super::document::read(dir.join("last_good.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound && batch.base.is_none() => {
            return Ok(Some(Recovered::single(batch.items)));
        }
        Err(e) => return Err(e.into()),
    };
    if Some(Fingerprint::from(Sha256::digest(&good))) == batch.base {
        if let Some(through) = batch.rollback_through {
            let mut fallback = super::store::parse_items(&good)?;
            ensure!(
                fallback.len() == through,
                "Pending rollback length mismatch"
            );
            fallback.extend_from_slice(suffix);
            return Ok(Some(Recovered {
                items: batch.items,
                fallback: Some(fallback),
            }));
        }
        if batch.full {
            return Ok(Some(Recovered::single(batch.items)));
        }
        let mut items = super::store::parse_items(&good)?;
        ensure!(items.len() == batch.through, "Pending base length mismatch");
        items.extend(batch.items);
        return Ok(Some(Recovered::single(items)));
    }
    // After the first rename, the recovery history must contain the entire
    // checkpoint followed by all results, not just a matching call ID.
    let items = super::store::parse_items(&good)?;
    let through = batch.rollback_through.unwrap_or(batch.through);
    let tail = items.get(through..).context("Missing pending base")?;
    let matches = if batch.full && batch.rollback_through.is_none() {
        items.starts_with(&batch.items)
    } else {
        tail.starts_with(suffix)
    };
    ensure!(
        matches && ToolPairs::valid(items.iter()),
        "Pending checkpoint does not match recovery history"
    );
    if live.is_some_and(|v| v.ends_with(tail)) {
        // Both renames finished. Normal loading retains any edit fallback.
        Ok(None)
    } else if batch.rollback_through.is_some() {
        // Keep the unvalidated edit as well as the completed recovery history.
        let mut edited = batch.items;
        edited.truncate(batch.through);
        edited.extend_from_slice(tail);
        Ok(Some(Recovered {
            items: edited,
            fallback: Some(items),
        }))
    } else {
        Ok(Some(Recovered::single(items)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Mode, Session, message, tool_output};
    use serde_json::json;

    #[tokio::test]
    async fn crash_boundaries_keep_each_call_once_and_never_accept_a_foreign_base() -> Result<()> {
        for (size, divergent) in [(20, false), (150_000, false), (150_000, true)] {
            check_crash(size, divergent).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn second_batch_on_unvalidated_edit_recovers_both_prefixes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let open = |resume| {
            Session::open(
                tmp.path(),
                tmp.path(),
                Mode::Local,
                "m".into(),
                "low".into(),
                resume,
            )
        };
        let mut s = open(None)?;
        let live = s.dir.join("transcript.json");
        let good = s.dir.join("last_good.json");
        let pending = s.dir.join(FILE);
        let original = message("user", "original");
        let replacement = message("user", "replacement");
        s.push(message("developer", "environment"));
        s.push(original.clone());
        s.save().await?;
        s.accept(
            "first",
            [json!({"type":"function_call","call_id":"one"})],
            false,
        );
        s.push(tool_output("one", "edited"));
        crate::atomic(&live, &[&replacement])?;
        s.edits().await?;
        s.save().await?;
        let old_live = fs::read(&live)?;
        let old_good = fs::read(&good)?;
        s.push(message("user", "steered"));
        s.append_successor(vec![json!({"type":"function_call","call_id":"two"})]);
        s.save_before_tools().await?;
        let batch = fs::read(&pending)?;
        s.push(tool_output("two", "finished"));
        s.save().await?;
        drop(s);
        fs::write(&pending, batch)?;
        // Simulate crashes after both renames, after the first, and before either.
        for phase in [2, 1, 0] {
            if phase == 1 {
                fs::write(&live, &old_live)?;
            }
            if phase == 0 {
                fs::write(&good, &old_good)?;
            }
            let mut recovered = open(Some(""))?;
            let output = if phase == 0 {
                "[interrupted before completion]"
            } else {
                "finished"
            };
            assert_eq!(recovered.items()[0], replacement);
            assert_eq!(recovered.items()[5], tool_output("two", output));
            assert!(recovered.rollback());
            assert_eq!(recovered.items()[1], original);
            assert_eq!(recovered.items()[3], tool_output("one", "edited"));
            assert_eq!(recovered.items()[4], message("user", "steered"));
            assert_eq!(recovered.items()[6], tool_output("two", output));
            assert!(ToolPairs::valid(recovered.items().iter()));
        }
        Ok(())
    }

    async fn check_crash(size: usize, divergent: bool) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let open = |resume| {
            Session::open(
                tmp.path(),
                tmp.path(),
                Mode::Local,
                "m".into(),
                "low".into(),
                resume,
            )
        };
        let mut s = open(None)?;
        let dir = s.dir.clone();
        let live = dir.join("transcript.json");
        let good = dir.join("last_good.json");
        let pending = dir.join(FILE);
        s.push(message("user", "x".repeat(size)));
        if divergent {
            s.save().await?;
            crate::atomic(&live, &[message("user", "accepted edit")])?;
            s.edits().await?;
        }
        s.save().await?;
        let base = fs::read(&good)?;
        s.accept(
            "id",
            [json!({"type":"function_call","call_id":"one"})],
            false,
        );
        s.save_before_tools().await?;
        let delta = fs::read(&pending)?;
        let batch: Batch<Vec<Value>> = serde_json::from_slice(&delta)?;
        assert_eq!(batch.full, divergent);
        assert_eq!(fs::read(&good)?, base);
        let edit = [message("user", "edited")];
        crate::atomic(&live, &edit)?;
        s.push(tool_output("one", "done"));
        s.push(message("user", "queued"));
        s.edits().await?;
        s.save().await?;
        assert!(!pending.exists());
        let published = fs::read(&live)?;
        let completed = fs::read(&good)?;
        drop(s);
        // Restore each possible pairing of the old and new files.
        fs::write(&pending, &delta)?;
        let mut both = open(Some(""))?;
        assert_eq!(both.items()[0], edit[0]);
        assert!(both.rollback());
        assert_eq!(both.items()[2], tool_output("one", "done"));
        drop(both);
        crate::atomic(&live, &edit)?;
        let mut between = open(Some(""))?;
        assert!(between.edits().await?.is_none());
        assert_eq!(between.items().len(), 4);
        assert_eq!(between.items()[3], message("user", "queued"));
        drop(between);
        fs::write(&good, &base)?;
        let interrupted = open(Some(""))?;
        assert_eq!(interrupted.items().len(), 3);
        if divergent {
            assert_eq!(interrupted.items()[0], message("user", "accepted edit"));
        }
        assert_eq!(
            interrupted.items()[2],
            tool_output("one", "[interrupted before completion]")
        );
        drop(interrupted);
        crate::atomic(&good, &edit)?;
        assert!(open(Some("")).is_err());
        fs::write(&live, published)?;
        fs::write(&good, completed)?;
        let mut invalid: Value = serde_json::from_slice(&delta)?;
        invalid["through"] = json!(999);
        crate::atomic(&pending, &invalid)?;
        assert!(open(Some("")).is_err());
        fs::write(&pending, b"{")?;
        assert!(open(Some("")).is_err());
        Ok(())
    }
}
