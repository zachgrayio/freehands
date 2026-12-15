pub mod acp;
pub mod agent;
pub mod auth;
pub mod compaction;
pub mod mcp;
pub mod session;
pub mod shell;
mod transport;
pub mod workspace;

use anyhow::Result;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn atomic(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    replace(path, |file| {
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, data)?;
        writer.flush()?;
        Ok(())
    })
}

pub(crate) fn replace(path: &Path, write: impl FnOnce(&mut fs::File) -> Result<()>) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    write(tmp.as_file_mut())?;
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

pub fn config(home: &Path) -> Result<Value> {
    let file = home.join("config.json");
    if !file.try_exists()? {
        return Ok(serde_json::json!({}));
    }
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}
pub fn lock(path: &Path) -> Result<fs::File> {
    try_lock(path)?.ok_or_else(|| anyhow::anyhow!("File is already locked"))
}
fn try_lock(path: &Path) -> Result<Option<fs::File>> {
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
pub fn configure(home: &Path, update: impl FnOnce(&mut Value)) -> Result<()> {
    let _guard = lock(&home.join("config.lock"))?;
    let mut data = config(home)?;
    update(&mut data);
    atomic(&home.join("config.json"), &data)
}

/// Acquire before submission, not on a blocking thread. A cancelled caller must
/// not release capacity while its non-preemptible work is still running.
async fn cpu<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    use std::sync::LazyLock;
    use tokio::sync::Semaphore;
    static SLOTS: LazyLock<Semaphore> = LazyLock::new(|| {
        let cores = std::thread::available_parallelism().map_or(2, usize::from);
        Semaphore::new(cores.saturating_sub(1).clamp(1, 8))
    });
    let permit = SLOTS.acquire().await?;
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await?)
}

/// The terminal/dispatcher stays on the calling thread. Tokio defaults to
/// one async worker per logical CPU available to the process.
pub fn run(app: impl Future<Output = Result<()>>) -> Result<()> {
    use std::time::Duration;
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    // Report invalid overrides as configuration errors instead of a Tokio panic.
    if let Some(value) = std::env::var_os("TOKIO_WORKER_THREADS") {
        let workers = value
            .to_string_lossy()
            .parse::<std::num::NonZeroUsize>()
            .map_err(|_| anyhow::anyhow!("TOKIO_WORKER_THREADS must be a positive integer"))?;
        builder.worker_threads(workers.get());
    }
    let runtime = builder.enable_all().build()?;
    let result = runtime.block_on(app);
    if std::env::var_os("FREEHAND_RUNTIME_STATS").is_some() {
        let stats = runtime.metrics();
        eprintln!(
            "runtime: workers={} tasks={} queued={}",
            stats.num_workers(),
            stats.num_alive_tasks(),
            stats.global_queue_depth()
        );
        #[cfg(target_has_atomic = "64")]
        for worker in 0..stats.num_workers() {
            eprintln!(
                "worker {worker}: busy_ms={} parks={}",
                stats.worker_total_busy_duration(worker).as_millis(),
                stats.worker_park_count(worker)
            );
        }
    }
    // Frontends drain owned work first. Don't hang indefinitely on abandoned
    // blocking operations (e.g. filesystem calls on an unavailable mount).
    runtime.shutdown_timeout(Duration::from_secs(5));
    result
}
