//! Latest-only, display-only accounting. No sampler runs for headless tools.
use process_wrap::tokio::ChildWrapper;
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Sampler;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use unix::Sampler;

/// Percentages of total logical CPU capacity and physical memory, if available.
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct Running {
    /// Sanitized single-line command label currently being sampled.
    pub command: String,
    /// Share of total logical CPU capacity in percent, if measured.
    pub cpu: Option<f64>,
    /// Share of total physical memory in percent, if measured.
    pub ram: Option<f64>,
    /// Final display sample, not a live process. Retain even commands that
    /// finish between two terminal paints.
    pub finished: bool,
}

impl Running {
    /// Construct a display sample for a running or finished command.
    pub fn new(command: String, cpu: Option<f64>, ram: Option<f64>, finished: bool) -> Self {
        Self {
            command,
            cpu,
            ram,
            finished,
        }
    }
}

struct Reading {
    // Cumulative CPU seconds divided by the system's logical processor count.
    cpu: f64,
    ram: Option<f64>,
}

struct Active<'a>(&'a watch::Sender<Option<Running>>);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|state| {
            if let Some(command) = state {
                command.finished = true;
            }
        });
    }
}

// Build the sampler before borrowing the child mutably to wait. The future is
// scoped to that wait; cancellation and failed waits also end sampling.
pub(super) fn observe<'a>(
    tx: Option<&'a watch::Sender<Option<Running>>>,
    command: &str,
    child: &dyn ChildWrapper,
) -> impl Future<Output = std::convert::Infallible> + use<'a> {
    let active = tx.filter(|tx| !tx.is_closed()).map(|tx| {
        tx.send_replace(Some(Running {
            command: crate::session::journal::tool_title(command).collect(),
            cpu: None,
            ram: None,
            finished: false,
        }));
        (Active(tx), Sampler::new(child))
    });
    async move {
        if let Some((active, sampler)) = active {
            let Some(mut sampler) = sampler else {
                return std::future::pending().await;
            };
            let mut previous = (Instant::now(), 0.0);
            loop {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let sample = sampler.sample().await;
                let now = Instant::now();
                let cpu = sample.as_ref().and_then(|s| {
                    let elapsed = now.duration_since(previous.0).as_secs_f64();
                    let delta = s.cpu - previous.1;
                    previous = (now, s.cpu);
                    (delta >= 0.0).then(|| (100.0 * delta / elapsed).min(100.0))
                });
                active.0.send_modify(|running| {
                    if let Some(r) = running {
                        r.cpu = cpu;
                        r.ram = sample.and_then(|s| s.ram);
                    }
                });
            }
        }
        std::future::pending().await
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
struct Sampler;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
impl Sampler {
    fn new(_: &dyn ChildWrapper) -> Option<Self> {
        None
    }
    async fn sample(&mut self) -> Option<Reading> {
        None
    }
}
