//! The footer only needs the last sample. The desktop needs every concurrent
//! invocation, including siblings that finish between paints. Use the same key
//! as events.jsonl, not the (potentially reused) PID or command string.
use super::{Instant, Mutex, Path, PathBuf, Running};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::LazyLock};

#[derive(Default)]
struct Job {
    command: String,
    start: Option<Instant>,
    cpu: Option<f64>,
    ram: Option<f64>,
    members: Vec<Value>,
}
static JOBS: LazyLock<Mutex<HashMap<PathBuf, Job>>> = LazyLock::new(Default::default);

fn jobs() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Job>> {
    JOBS.lock().expect("process history lock")
}
impl Job {
    fn snapshot(&self, path: &Path) -> Value {
        json!({
            "output_file": path, "command": self.command,
            "duration_s": self.start.map(|t| t.elapsed().as_secs_f64()),
            "cpu": self.cpu, "ram": self.ram, "members": self.members
        })
    }
}
/// Concurrent tool invocations in this process, keyed by their session output file.
pub fn active_processes() -> Vec<Value> {
    jobs().iter().map(|(p, j)| j.snapshot(p)).collect()
}
pub(crate) struct Track(PathBuf);
impl Drop for Track {
    fn drop(&mut self) {
        jobs().remove(&self.0);
    }
}
pub(crate) fn track(path: &Path, command: &str) -> Track {
    jobs().insert(
        path.into(),
        Job {
            command: command.into(),
            start: Some(Instant::now()),
            ..Default::default()
        },
    );
    Track(path.into())
}
impl Track {
    pub(crate) async fn finish(self, s: &crate::session::Session) {
        let job = jobs().remove(&self.0);
        if let Some(job) = job
            && (job.cpu.is_some() || job.ram.is_some() || !job.members.is_empty())
        {
            let _ = s.log("resources", job.snapshot(&self.0)).await;
        }
    }
}
pub(super) fn update(path: &Path, sample: &Running) {
    if let Some(j) = jobs().get_mut(path) {
        j.cpu = sample.cpu.or(j.cpu);
        j.ram = sample.ram.or(j.ram);
    }
}
#[cfg(windows)]
pub(super) fn members(path: &Path, rows: &[Value]) {
    if let Some(j) = jobs().get_mut(path) {
        for old in &mut j.members {
            old["running"] = Value::Bool(false);
        }
        for row in rows {
            if let Some(old) = j
                .members
                .iter_mut()
                .find(|v| v["pid"] == row["pid"] && v["created"] == row["created"])
            {
                *old = row.clone();
            } else {
                j.members.push(row.clone());
            }
        }
    }
}
