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
    atomic_checked(path, data, None)
}

pub(crate) fn atomic_checked(
    path: &Path,
    data: &impl serde::Serialize,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<()> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().context("Path has no parent directory")?)?;
    {
        let mut writer = std::io::BufWriter::new(tmp.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, data)?;
        writer.flush()?;
    }
    publish_checked(path, tmp, cancel)
}

pub(crate) fn replace(path: &Path, write: impl FnOnce(&mut fs::File) -> Result<()>) -> Result<()> {
    let parent = path.parent().context("Path has no parent directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    write(tmp.as_file_mut())?;
    publish(path, tmp)
}

pub(crate) fn publish(path: &Path, tmp: tempfile::NamedTempFile) -> Result<()> {
    publish_checked(path, tmp, None)
}

fn publish_checked(
    path: &Path,
    mut tmp: tempfile::NamedTempFile,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<()> {
    tmp.as_file().sync_all()?;
    // Windows scanners/readers can briefly deny replacement. Retry the same
    // staged file, never the OAuth exchange that produced its contents.
    for attempt in 1..=5 {
        // The rename is the commit point. Never claim cancellation after
        // it succeeds, even if a cancellation raced the syscall.
        anyhow::ensure!(
            !cancel.is_some_and(|c| c.is_cancelled()),
            "Metadata request cancelled"
        );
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
    Ok(read_config(home)?.unwrap_or_else(|| serde_json::json!({})))
}
pub(crate) fn read_config(home: &Path) -> Result<Option<Value>> {
    match fs::read(home.join("config.json")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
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
// A concurrent fork can hold a duplicate descriptor until exec. Release the
// advisory lock at the end of the critical section, not at the last close.
pub(crate) struct LockGuard(pub(crate) fs::File);
impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
#[test]
fn lock_release_does_not_wait_for_duplicate_descriptor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("lock");
    let guard = LockGuard(lock(&path)?);
    let _duplicate = guard.0.try_clone()?;
    assert!(try_lock(&path)?.is_none());
    drop(guard);
    assert!(try_lock(&path)?.is_some());
    Ok(())
}

/// Save a settings draft only if the configuration still matches the one opened.
pub fn replace_config(home: &Path, original: &Value, draft: &Value) -> Result<()> {
    let _guard = LockGuard(lock(&home.join("config.lock"))?);
    anyhow::ensure!(
        config(home)? == *original,
        "Config changed on disk. Cancel and reopen before applying."
    );
    if original != draft {
        atomic(&home.join("config.json"), draft)?;
    }
    Ok(())
}

/// Atomically update `$FREEHANDS_HOME/config.json` under `config.lock`.
pub fn configure(home: &Path, update: impl FnOnce(&mut Value)) -> Result<()> {
    let _guard = LockGuard(lock(&home.join("config.lock"))?);
    let mut data = config(home)?;
    update(&mut data);
    atomic(&home.join("config.json"), &data)
}

#[cfg(test)]
#[test]
fn cancellation_during_serialization_keeps_original_metadata() -> Result<()> {
    use tokio_util::sync::CancellationToken;
    struct CancelOnWrite(CancellationToken);
    impl serde::Serialize for CancelOnWrite {
        fn serialize<S: serde::Serializer>(&self, out: S) -> std::result::Result<S::Ok, S::Error> {
            self.0.cancel();
            out.serialize_str("new")
        }
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("session.json");
    atomic(&path, &"original")?;
    let cancel = CancellationToken::new();
    assert!(atomic_checked(&path, &CancelOnWrite(cancel.clone()), Some(&cancel)).is_err());
    assert_eq!(fs::read_to_string(path)?, r#""original""#);
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}
