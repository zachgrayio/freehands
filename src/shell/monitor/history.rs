//! Per-invocation samples for command rows and the process inspector. Key by
//! output file, not the (potentially reused) PID or command string.
use super::{
    Instant, Mutex, Path,
    report::{Details, Identity, MEMBER_LIMIT, ProcessInfo, ProcessReport},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, OnceLock},
};

pub(super) struct Job {
    command: String,
    log: Option<crate::session::EventLog>,
    start: Instant,
    display: OnceLock<tokio::sync::watch::Sender<ProcessReport>>,
    samples: Mutex<Samples>,
}
#[derive(Default)]
struct Samples {
    writes: freehands_code_mode::WriteLog,
    cpu: Option<f64>,
    ram: Option<f64>,
    members: indexmap::IndexMap<Identity, Value>,
    details: Details,
}
static JOBS: LazyLock<Mutex<HashMap<Arc<Path>, Arc<Job>>>> = LazyLock::new(Default::default);

fn jobs() -> std::sync::MutexGuard<'static, HashMap<Arc<Path>, Arc<Job>>> {
    JOBS.lock().expect("process history lock")
}
impl Job {
    fn snapshot(&self, path: &Path) -> Value {
        let s = self.samples.lock().expect("process samples");
        json!({
            "output_file": path, "command": self.command,
            "duration_s": self.start.elapsed().as_secs_f64(),
            "cpu": s.cpu, "ram": s.ram, "members": s.members.values().collect::<Vec<_>>()
        })
    }
}
/// Concurrent tool invocations in this process, keyed by their session output file.
pub fn active_processes() -> Vec<Value> {
    let active: Vec<_> = jobs()
        .iter()
        .map(|(p, j)| (Arc::clone(p), Arc::clone(j)))
        .collect();
    active.into_iter().map(|(p, j)| j.snapshot(&p)).collect()
}
// Resolve once per child. Sampling never takes the registry lock.
pub(super) fn lookup(path: &Path) -> Option<Arc<Job>> {
    jobs().get(path).cloned()
}
pub(crate) struct Track<'a> {
    path: &'a Path,
    finished: bool,
}
impl Drop for Track<'_> {
    fn drop(&mut self) {
        if !self.finished {
            jobs().remove(self.path);
        }
    }
}
pub(crate) fn track<'a>(
    path: &'a Path,
    command: &str,
    log: Option<crate::session::EventLog>,
) -> Track<'a> {
    let job = Job {
        command: command.into(),
        log,
        start: Instant::now(),
        samples: Default::default(),
        display: OnceLock::new(),
    };
    jobs().insert(Arc::from(path), Arc::new(job));
    Track {
        path,
        finished: false,
    }
}
pub(in crate::shell) fn writes(path: &Path, writes: freehands_code_mode::WriteLog) {
    if let Some(job) = lookup(path) {
        job.samples.lock().expect("process samples").writes = writes;
    }
}

pub(in crate::shell) fn launches(
    path: &Path,
    parent: Option<u32>,
    records: Vec<freehands_code_mode::Launch>,
) {
    if let Some(job) = lookup(path) {
        let report = {
            let mut s = job.samples.lock().expect("process samples");
            s.details.add_launches(parent, records);
            job.display
                .get()
                .map(|_| s.details.report((s.cpu, s.ram), &s.members))
        };
        if let (Some(tx), Some(report)) = (job.display.get(), report) {
            tx.send_replace(report);
        }
    }
}
pub(in crate::shell) fn job_log(path: &Path) -> Option<crate::session::EventLog> {
    lookup(path)?.log.clone()
}
impl Track<'_> {
    pub(in crate::shell) async fn finish_background(
        mut self,
        id: u64,
        code: i32,
        reason: &str,
        totals: Option<super::Totals>,
    ) {
        let job = jobs().remove(self.path);
        self.finished = true;
        if let Some(job) = job
            && let Some(log) = &job.log
        {
            let mut data = job.snapshot(self.path);
            data["job_id"] = id.into();
            data["exit_code"] = code.into();
            data["reason"] = reason.into();
            if let Some(totals) = totals {
                data["cpu_seconds"] = totals.cpu_seconds.into();
                let field = if cfg!(windows) {
                    "peak_job_commit_bytes"
                } else {
                    "max_child_rss_bytes"
                };
                data[field] = totals.peak_bytes.into();
            }
            let _ = log.clone().background(data).await;
        }
    }
    pub(crate) fn take_writes(&self) -> freehands_code_mode::WriteLog {
        let job = lookup(self.path).expect("registered job");
        std::mem::take(&mut job.samples.lock().expect("process samples").writes)
    }
    pub(crate) fn watch(&self) -> tokio::sync::watch::Receiver<ProcessReport> {
        let job = lookup(self.path).expect("registered job");
        job.display
            .get_or_init(|| tokio::sync::watch::channel(ProcessReport::default()).0)
            .subscribe()
    }

    pub(crate) async fn finish(mut self, s: &crate::session::Session) -> ProcessReport {
        let job = jobs().remove(self.path);
        self.finished = true;
        if let Some(job) = job {
            if job.has_samples() {
                let _ = s.log("resources", job.snapshot(self.path)).await;
            }
            let mut report = job.report();
            for member in &mut report.members {
                member.running = false;
            }
            return report;
        }
        ProcessReport::default()
    }
}
impl Job {
    fn report(&self) -> ProcessReport {
        let s = self.samples.lock().expect("process samples");
        s.details.report((s.cpu, s.ram), &s.members)
    }
    pub(super) fn live_members(&self) -> Vec<ProcessInfo> {
        self.report().members
    }
    fn has_samples(&self) -> bool {
        let j = self.samples.lock().expect("process samples");
        j.cpu.is_some() || j.ram.is_some() || !j.members.is_empty()
    }
    pub(super) fn update(
        &self,
        cpu: Option<f64>,
        ram: Option<f64>,
        members: &mut Vec<Value>,
        commands: &mut Vec<(Identity, String)>,
    ) {
        let mut j = self.samples.lock().expect("process samples");
        j.cpu = cpu.or(j.cpu);
        j.ram = ram.or(j.ram);
        j.details.add_commands(commands);
        for old in j.members.values_mut() {
            old["running"] = Value::Bool(false);
        }
        // Drain rather than cloning JSON. Keep the sampler's vector allocation
        // and distinguish a reused PID by the process creation timestamp.
        for row in members.drain(..) {
            if let (Some(pid), Some(created)) = (row["pid"].as_u64(), row["created"].as_u64()) {
                let id = (pid, created);
                if j.members.len() < MEMBER_LIMIT || j.members.contains_key(&id) {
                    j.members.insert(id, row);
                }
            }
        }
        let report = self
            .display
            .get()
            .map(|_| j.details.report((j.cpu, j.ram), &j.members));
        drop(j);
        if let (Some(tx), Some(report)) = (self.display.get(), report) {
            tx.send_replace(report);
        }
    }
}
#[test]
fn cached_sampler_cannot_update_a_replacement_job() {
    let path = Path::new("test-replaced-history");
    let first = track(path, "first", None);
    let old = lookup(path).expect("first sampler");
    drop(first);
    let next = track(path, "next", None);
    let display = next.watch();
    old.update(Some(1.0), None, &mut Vec::new(), &mut Vec::new());
    assert_eq!(display.borrow().usage, (None, None));
    lookup(path)
        .expect("next sampler")
        .update(Some(2.0), None, &mut Vec::new(), &mut Vec::new());
    assert_eq!(display.borrow().usage, (Some(2.0), None));
}

#[cfg(all(windows, test))]
#[test]
fn member_updates_move_rows_and_distinguish_reused_pids() {
    let path = Path::new("test-member-history");
    let tracking = track(path, "test", None);
    let job = lookup(path).expect("registered job");
    let row = |created, bytes| json!({"pid":7,"created":created,"bytes":bytes,"running":true});
    let mut rows = vec![row(1, 10)];
    job.update(None, None, &mut rows, &mut Vec::new());
    assert!(rows.is_empty());
    rows.push(row(1, 20));
    job.update(None, None, &mut rows, &mut Vec::new());
    rows.push(row(2, 30));
    job.update(None, None, &mut rows, &mut Vec::new());
    let snapshot = job.snapshot(path);
    assert_eq!(snapshot["members"].as_array().expect("members").len(), 2);
    assert_eq!(snapshot["members"][0]["bytes"], 20);
    assert_eq!(snapshot["members"][0]["running"], false);
    assert_eq!(snapshot["members"][1], row(2, 30));
    drop(tracking);
    assert!(!jobs().contains_key(path));
}

#[test]
fn process_arguments_do_not_enter_resource_logs() {
    let path = Path::new("process-arguments");
    let _tracking = track(path, "cell", None);
    let job = lookup(path).expect("active job");
    let mut rows = vec![json!({"pid":1,"created":1,"image":"app"})];
    let mut commands = vec![((1, 1), "app --example=private".to_owned())];
    job.update(None, None, &mut rows, &mut commands);
    assert_eq!(
        job.report().members[0].command.as_deref(),
        Some("app --example=private")
    );
    assert!(!job.snapshot(path).to_string().contains("private"));
}

#[test]
fn member_history_caps_new_identities_but_refreshes_known_ones() {
    let path = Path::new("bounded-member-history");
    let _tracking = track(path, "test", None);
    let job = lookup(path).expect("active job");
    let row = |pid: usize| json!({"pid":pid,"created":1,"running":true});
    let mut rows = (1..=MEMBER_LIMIT).map(row).collect();
    job.update(None, None, &mut rows, &mut Vec::new());
    rows.extend([row(MEMBER_LIMIT + 1), row(1)]);
    job.update(None, None, &mut rows, &mut Vec::new());
    let snapshot = job.snapshot(path);
    let members = snapshot["members"].as_array().expect("members");
    assert_eq!(members.len(), MEMBER_LIMIT);
    assert_eq!(members[0]["running"], true);
    assert_eq!(members[1]["running"], false);
    assert!(rows.is_empty());
}
