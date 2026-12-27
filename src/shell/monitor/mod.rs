//! Per-process-tree sampling. Managed jobs retain their own history between cells.
use process_wrap::tokio::ChildWrapper;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub(super) mod history;
pub(super) mod report;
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
    /// Observed processes in this invocation's tree.
    pub members: Vec<report::ProcessInfo>,
}

impl Running {
    /// Construct a display sample for a running or finished command.
    pub fn new(command: String, cpu: Option<f64>, ram: Option<f64>, finished: bool) -> Self {
        Self {
            command,
            cpu,
            ram,
            finished,
            members: Vec::new(),
        }
    }
}

// Keep native high-water marks distinct from sampled resident memory:
// Windows reports job-wide commit while Unix reports maximum child RSS.
#[derive(Default)]
pub(super) struct Totals {
    pub cpu_seconds: f64,
    pub peak_bytes: u64,
}
#[cfg(windows)]
pub(super) use windows::{interpreter, join_members, notebook_members, pin_members, totals};

#[derive(Default)]
struct Members {
    rows: Vec<serde_json::Value>,
    // Only query arguments on the first sighting, never on every meter tick.
    #[cfg(any(windows, target_os = "linux"))]
    seen: std::collections::HashSet<report::Identity>,
    commands: Vec<(report::Identity, String)>,
}
#[cfg(any(windows, target_os = "linux"))]
impl Members {
    fn capture(&mut self, id: report::Identity, command: impl FnOnce() -> Option<String>) {
        if self.seen.len() < report::MEMBER_LIMIT
            && self.seen.insert(id)
            && let Some(line) = command()
        {
            self.commands.push((id, report::display_command(&line)));
        }
    }
}

struct Reading {
    // Cumulative CPU seconds divided by the system's logical processor count.
    cpu: f64,
    ram: Option<f64>,
}

// Each output path identifies one call, even for duplicate command strings.
// The legacy watch channel shows one active sample. Finishing a sibling must not end it.
pub(super) struct Monitor {
    tx: watch::Sender<Option<Running>>,
    active: Mutex<indexmap::IndexMap<PathBuf, Running>>,
}
impl Monitor {
    pub(super) fn subscribe(&self) -> watch::Receiver<Option<Running>> {
        self.tx.subscribe()
    }
    pub(super) fn new(tx: watch::Sender<Option<Running>>) -> Self {
        Self {
            tx,
            active: Mutex::default(),
        }
    }
}
struct Active<'a>(&'a Monitor, &'a Path);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        let mut calls = self.0.active.lock().expect("process samples");
        if let Some(mut finished) = calls.shift_remove(self.1) {
            finished.finished = true;
            self.0.tx.send_replace(Some(
                calls.last().map(|(_, r)| r.clone()).unwrap_or(finished),
            ));
        }
    }
}

// Build the sampler before borrowing the child mutably to wait. The future is
// scoped to that wait; cancellation and failed waits also end sampling.
pub(super) fn observe<'a>(
    monitor: Option<&'a Monitor>,
    path: &'a Path,
    command: &str,
    child: &dyn ChildWrapper,
    #[cfg(target_os = "macos")] leader: Option<u32>,
    fresh: bool,
) -> impl Future<Output = std::convert::Infallible> + use<'a> {
    let active = monitor.filter(|m| !m.tx.is_closed()).map(|m| {
        let sample = Running {
            command: crate::session::journal::tool_title(command).collect(),
            cpu: None,
            ram: None,
            finished: false,
            members: Vec::new(),
        };
        {
            let mut calls = m.active.lock().expect("process samples");
            calls.insert(path.to_owned(), sample.clone());
            m.tx.send_replace(Some(sample));
        }
        Active(m, path)
    });
    let sampler = active.as_ref().and_then(|_| {
        #[cfg(target_os = "macos")]
        if let Some(pid) = leader {
            return Sampler::for_leader(pid);
        }
        Sampler::new(child)
    });
    sample_loop(active, path, sampler, fresh)
}

// A job is not part of the interpreter's resource counters. Do not replace
// the foreground cell in the legacy watch channel while it is running.
pub(super) fn background<'a>(
    path: &'a Path,
    child: &dyn ChildWrapper,
    leader: u32,
) -> impl Future<Output = std::convert::Infallible> + use<'a> {
    #[cfg(not(target_os = "macos"))]
    let sampler = {
        let _ = leader;
        Sampler::new(child)
    };
    #[cfg(target_os = "macos")]
    let sampler = {
        let _ = child;
        Sampler::for_leader(leader)
    };
    sample_loop(None, path, sampler, true)
}

async fn sample_loop(
    active: Option<Active<'_>>,
    path: &Path,
    sampler: Option<Sampler>,
    fresh: bool,
) -> std::convert::Infallible {
    let Some(mut sampler) = sampler else {
        std::future::pending::<std::convert::Infallible>().await
    };
    // A persistent notebook's counters include earlier calls. Start
    // its delta from the current reading, not from process creation.
    let history = history::lookup(path);
    let baseline = if fresh {
        Some(0.0)
    } else {
        sampler.sample().await.map(|s| s.cpu)
    };
    let mut previous = (Instant::now(), baseline);
    // A short first interval catches compilers and helpers that
    // disappear before the normal sampling cadence.
    let mut delay = if cfg!(windows) { 8 } else { 50 };
    loop {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        delay = (delay * 3).min(400);
        let sample = sampler.sample().await;
        let now = Instant::now();
        let cpu = sample.as_ref().and_then(|s| {
            let elapsed = now.duration_since(previous.0).as_secs_f64();
            let last = previous.1;
            previous = (now, Some(s.cpu));
            let delta = s.cpu - last?;
            (delta >= 0.0).then(|| (100.0 * delta / elapsed).min(100.0))
        });
        let ram = sample.and_then(|s| s.ram);
        // Never nest the per-runner lock with process-wide history or a row watch.
        let report = if let Some(job) = &history {
            job.update(
                cpu,
                ram,
                &mut sampler.members.rows,
                &mut sampler.members.commands,
            );
            active.as_ref().map(|_| job.live_members())
        } else {
            None
        };
        let Some(active) = &active else { continue };
        let mut calls = active.0.active.lock().expect("process samples");
        let selected = calls.last().is_some_and(|(id, _)| id == path);
        if let Some(r) = calls.get_mut(path) {
            r.cpu = cpu;
            r.ram = ram;
            if let Some(members) = report {
                r.members = members;
            }
            if selected {
                active.0.tx.send_replace(Some(r.clone()));
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
struct Sampler {
    members: Members,
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
impl Sampler {
    fn new(_: &dyn ChildWrapper) -> Option<Self> {
        None
    }
    async fn sample(&mut self) -> Option<Reading> {
        None
    }
}
