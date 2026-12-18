//! Shared local file operations, independent of session and credential formats.

use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// Count encoded bytes without materializing a second JSON document.
#[derive(Default)]
pub(crate) struct Size(pub usize);
impl Write for Size {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Current Unix timestamp in whole seconds.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Serialize `data` as pretty JSON and atomically replace `path`.
pub fn atomic(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    replace(path, |file| {
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, data)?;
        writer.flush()?;
        Ok(())
    })
}

pub(crate) fn replace(path: &Path, write: impl FnOnce(&mut fs::File) -> Result<()>) -> Result<()> {
    let parent = path.parent().context("Path has no parent directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    write(tmp.as_file_mut())?;
    publish(path, tmp)
}

pub(crate) fn publish(path: &Path, mut tmp: tempfile::NamedTempFile) -> Result<()> {
    tmp.as_file().sync_all()?;
    // Windows scanners/readers can briefly deny replacement. Retry the same
    // staged file, never the OAuth exchange that produced its contents.
    for attempt in 1..=5 {
        match tmp.persist(path) {
            Ok(_) => break,
            Err(e)
                if cfg!(windows)
                    && attempt < 5
                    && (e.error.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(e.error.raw_os_error(), Some(32 | 33))) =>
            {
                tmp = e.file;
                std::thread::sleep(std::time::Duration::from_millis(20 * attempt));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Load `$FREEHANDS_HOME/config.json`, returning an empty JSON object if absent.
pub fn config(home: &Path) -> Result<Value> {
    let file = home.join("config.json");
    if !file.try_exists()? {
        return Ok(serde_json::json!({}));
    }
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}
/// Acquire an exclusive non-blocking OS lock on `path`.
pub fn lock(path: &Path) -> Result<fs::File> {
    try_lock(path)?.ok_or_else(|| anyhow::anyhow!("File is already locked"))
}
pub(crate) fn try_lock(path: &Path) -> Result<Option<fs::File>> {
    let f = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}
/// Atomically update `$FREEHANDS_HOME/config.json` under `config.lock`.
pub fn configure(home: &Path, update: impl FnOnce(&mut Value)) -> Result<()> {
    let _guard = lock(&home.join("config.lock"))?;
    let mut data = config(home)?;
    update(&mut data);
    atomic(&home.join("config.json"), &data)
}
