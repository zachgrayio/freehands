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
    items: T,
}

pub(super) fn stage(
    dir: &Path,
    mirrored: Option<Fingerprint>,
    through: usize,
    items: &[Value],
) -> Result<NamedTempFile> {
    let base = match fs::File::open(dir.join("last_good.json")) {
        Ok(mut file) => {
            let mut hash = Sha256::new();
            io::copy(&mut file, &mut hash)?;
            Some(hash.finalize().into())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    // An accepted edit can still differ from the last rollback prefix. Never
    // append the current response to that older prefix on recovery.
    let full = mirrored.is_none() || mirrored != base;
    let mut tmp = NamedTempFile::new_in(dir)?;
    let mut out = BufWriter::new(tmp.as_file_mut());
    serde_json::to_writer(
        &mut out,
        &Batch {
            version: 1,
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
pub(super) fn recover(dir: &Path, live: Option<&[Value]>) -> Result<Option<Vec<Value>>> {
    let bytes = match fs::read(dir.join(FILE)) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let batch: Batch<Vec<Value>> =
        serde_json::from_slice(&bytes).context("Invalid pending checkpoint")?;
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
        batch.version == 1
            && batch.items.iter().all(Value::is_object)
            && suffix.iter().any(|i| i["type"] == "function_call")
            && suffix.iter().all(|i| i["type"] != "function_call_output"),
        "Unsupported or invalid pending checkpoint"
    );
    let good = match fs::read(dir.join("last_good.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound && batch.base.is_none() => {
            return Ok(Some(batch.items));
        }
        Err(e) => return Err(e.into()),
    };
    if Some(Fingerprint::from(Sha256::digest(&good))) == batch.base {
        if batch.full {
            return Ok(Some(batch.items));
        }
        let mut items = super::store::parse_items(&good)?;
        ensure!(items.len() == batch.through, "Pending base length mismatch");
        items.extend(batch.items);
        return Ok(Some(items));
    }
    // After the first rename, the recovery history must contain the entire
    // checkpoint followed by all results, not just a matching call ID.
    let items = super::store::parse_items(&good)?;
    let tail = items.get(batch.through..).context("Missing pending base")?;
    let recorded = if batch.full { &items[..] } else { tail };
    ensure!(
        recorded.starts_with(&batch.items) && ToolPairs::valid(items.iter()),
        "Pending checkpoint does not match recovery history"
    );
    if live.is_some_and(|v| v.ends_with(tail)) {
        // Both renames finished. Normal loading retains any edit fallback.
        Ok(None)
    } else {
        Ok(Some(items))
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
