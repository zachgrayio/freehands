//! Runtime construction and bounded admission for CPU work.
use anyhow::Result;

/// Acquire before submission, not on a blocking thread. A cancelled caller must
/// not release capacity while its non-preemptible work is still running.
pub(crate) async fn cpu<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    Ok(spawn_cpu(job).await?.await?)
}

/// Separating admission lets a caller cancel while waiting for capacity
/// and still join an admitted job before reusing its input.
pub(crate) async fn spawn_cpu<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<tokio::task::JoinHandle<T>> {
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
    }))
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
    if std::env::var_os("FREEHANDS_RUNTIME_STATS").is_some() {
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
