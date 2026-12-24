use super::{ChildWrapper, Reading};

pub(super) struct Sampler {
    leader: u32,
    pub(super) members: super::Members,
    cpus: f64,
    #[cfg(target_os = "macos")]
    previous: std::collections::HashMap<i32, u64>,
    #[cfg(target_os = "macos")]
    ticks: u64,
}

impl Sampler {
    pub(super) fn new(child: &dyn ChildWrapper) -> Option<Self> {
        Self::for_leader(child.id()?)
    }
    pub(super) fn for_leader(leader: u32) -> Option<Self> {
        Some(Self {
            leader,
            members: Default::default(),
            cpus: sysconf(libc::_SC_NPROCESSORS_ONLN)? as f64,
            #[cfg(target_os = "macos")]
            previous: Default::default(),
            #[cfg(target_os = "macos")]
            ticks: 0,
        })
    }
}

fn sysconf(key: libc::c_int) -> Option<u64> {
    // SAFETY: sysconf takes only a numeric selector, no pointers.
    let n = unsafe { libc::sysconf(key) };
    (n > 0).then_some(n as u64)
}

#[cfg(target_os = "linux")]
impl Sampler {
    pub(super) async fn sample(&mut self) -> Option<Reading> {
        let leader = self.leader;
        let cpus = self.cpus;
        let mut members = std::mem::take(&mut self.members);
        members.rows.clear();
        let (reading, members) = tokio::task::spawn_blocking(move || {
            let mut ticks = 0u64;
            let mut pages = 0u64;
            // Each worker/job has a dedicated subreaper. Walk its children,
            // not the supervisor itself or processes belonging to other jobs.
            // A descendant may create a new session or be adopted directly.
            // This is a best-effort live sample, never a cleanup predicate.
            let mut pending = Vec::new();
            children(leader, &mut pending);
            let mut seen = std::collections::HashSet::new();
            while let Some((pid, parent)) = pending.pop() {
                if seen.contains(&pid) {
                    continue;
                }
                // Processes can exit or move between reads. Check the parent
                // again before following a possibly stale children entry.
                let path = std::path::PathBuf::from(format!("/proc/{pid}"));
                if let Ok(stat) = std::fs::read(path.join("stat"))
                    && let Some((time, rss, created)) = child_stat(&stat, parent)
                {
                    seen.insert(pid);
                    capture(&mut members, parent, pid, &path, created, rss);
                    ticks += time;
                    pages += rss;
                    children(pid, &mut pending);
                }
            }
            if seen.is_empty() {
                return None;
            }
            Some((
                Reading {
                    cpu: ticks as f64 / sysconf(libc::_SC_CLK_TCK)? as f64 / cpus,
                    ram: sysconf(libc::_SC_PHYS_PAGES).map(|all| 100.0 * pages as f64 / all as f64),
                },
                members,
            ))
        })
        .await
        .ok()??;
        self.members = members;
        Some(reading)
    }
}

// Linux lists children per thread, not per process. In particular a JVM
// or notebook may launch commands from a thread other than its main one.
#[cfg(target_os = "linux")]
fn children(pid: u32, pending: &mut Vec<(u32, u32)>) {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return;
    };
    for task in tasks.flatten() {
        if let Ok(ids) = std::fs::read_to_string(task.path().join("children")) {
            for id in ids.split_ascii_whitespace() {
                if let Ok(child) = id.parse() {
                    pending.push((child, pid));
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn child_stat(stat: &[u8], parent: u32) -> Option<(u64, u64, u64)> {
    // The comm field can include ')' and need not be UTF-8.
    let tail = &stat[stat.iter().rposition(|&b| b == b')')? + 1..];
    let mut fields = std::str::from_utf8(tail).ok()?.split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X") || fields.next()?.parse::<u32>().ok()? != parent {
        return None;
    }
    // 14..17: user, kernel and reaped child times. 22: start time. 24: RSS.
    let ticks = fields.nth(9)?.parse::<u64>().ok()?
        + fields.next()?.parse::<u64>().ok()?
        + fields.next()?.parse::<u64>().ok()?
        + fields.next()?.parse::<u64>().ok()?;
    let created = fields.nth(4)?.parse().ok()?;
    Some((ticks, fields.nth(1)?.parse().ok()?, created))
}

#[cfg(target_os = "linux")]
fn capture(
    members: &mut super::Members,
    parent: u32,
    pid: u32,
    path: &std::path::Path,
    created: u64,
    rss: u64,
) {
    use std::io::Read;
    let image = std::fs::read_link(path.join("exe")).ok();
    let mut command = None;
    let id = (u64::from(pid), created);
    if members.seen.len() < super::report::MEMBER_LIMIT
        && !members.seen.contains(&id)
        && let Ok(file) = std::fs::File::open(path.join("cmdline"))
    {
        let mut raw = Vec::new();
        if file.take(16385).read_to_end(&mut raw).is_ok() && raw.len() <= 16384 {
            command = Some(
                String::from_utf8_lossy(&raw)
                    .trim_end_matches('\0')
                    .replace('\0', " "),
            );
        }
    }
    // Recheck creation time and parent before publishing any data read
    // via this PID, which might have been reused since the previous stat.
    if let Ok(check) = std::fs::read(path.join("stat"))
        && child_stat(&check, parent).is_some_and(|(_, _, start)| start == created)
    {
        members.capture(id, || command);
        members.rows.push(serde_json::json!({
            "pid":pid,"parent":parent,"created":created,
            "image":image.as_deref().map(|p|p.to_string_lossy()),
            "running":true,"bytes":rss*sysconf(libc::_SC_PAGESIZE).unwrap_or(0)
        }));
    }
}

#[cfg(target_os = "macos")]
impl Sampler {
    pub(super) async fn sample(&mut self) -> Option<Reading> {
        let leader = self.leader as i32;
        self.members.rows.clear();
        let Census {
            times,
            ram,
            seconds_per_tick,
            rows,
        } = tokio::task::spawn_blocking(move || group(leader))
            .await
            .ok()??;
        // A PID disappearing from the process group must not subtract the
        // CPU it consumed from the next sample.
        for (pid, ticks) in &times {
            self.ticks += ticks.saturating_sub(self.previous.get(pid).copied().unwrap_or(0));
        }
        self.previous = times;
        self.members.rows = rows;
        Some(Reading {
            cpu: self.ticks as f64 * seconds_per_tick / self.cpus,
            ram,
        })
    }
}

#[cfg(target_os = "macos")]
struct Census {
    times: std::collections::HashMap<i32, u64>,
    ram: Option<f64>,
    seconds_per_tick: f64,
    rows: Vec<serde_json::Value>,
}

#[cfg(target_os = "macos")]
#[allow(deprecated)] // Mach timebase is needed for proc_taskinfo on Apple silicon.
fn group(leader: i32) -> Option<Census> {
    // Keep group members even if their parent exited (Darwin has no
    // subreaper). Also follow live children across setpgid/setsid. This
    // best-effort snapshot is never used for signalling or cleanup.
    let mut buf = vec![0i32; 64];
    let mut pending = Vec::new();
    let mut enqueue = |parent: Option<i32>, pending: &mut Vec<(i32, Option<i32>)>| {
        loop {
            let Ok(bytes) = i32::try_from(size_of_val(buf.as_slice())) else {
                return;
            };
            // SAFETY: writable pid_t buffer; libproc takes a byte capacity
            // and returns a count of PIDs. Retry a possibly truncated list.
            let count = unsafe {
                let ptr = buf.as_mut_ptr().cast();
                match parent {
                    Some(pid) => libc::proc_listchildpids(pid, ptr, bytes),
                    None => libc::proc_listpgrppids(leader, ptr, bytes),
                }
            };
            if count <= 0 {
                return;
            }
            if (count as usize) < buf.len() {
                pending.extend(buf[..count as usize].iter().map(|&pid| (pid, parent)));
                return;
            }
            buf.resize(buf.len() * 2, 0);
        }
    };
    enqueue(None, &mut pending);
    let mut times = std::collections::HashMap::new();
    let mut rows = Vec::new();
    let mut rss = 0;
    while let Some((pid, parent)) = pending.pop() {
        if pid <= 0 || times.contains_key(&pid) {
            continue;
        }
        let mut task = std::mem::MaybeUninit::<libc::proc_taskallinfo>::uninit();
        let size = size_of::<libc::proc_taskallinfo>() as i32;
        // SAFETY: only read a complete response. Verify the group or parent
        // from the same record as CPU and RSS; a PID may have moved or exited.
        let info = unsafe {
            if libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKALLINFO,
                0,
                task.as_mut_ptr().cast(),
                size,
            ) != size
            {
                continue;
            }
            task.assume_init()
        };
        let member = match parent {
            Some(parent) => info.pbsd.pbi_ppid == parent as u32,
            None => info.pbsd.pbi_pgid == leader as u32,
        };
        if !member || info.pbsd.pbi_status == libc::SZOMB {
            continue;
        }
        // Reuse the verified kernel record, including for setsid descendants.
        // Argument hints come from worker launches, not the process environment.
        let bsd = &info.pbsd;
        let name = if bsd.pbi_name[0] == 0 {
            &bsd.pbi_comm[..]
        } else {
            &bsd.pbi_name[..]
        };
        let bytes: Vec<u8> = name
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        rows.push(serde_json::json!({
            "pid":pid, "parent":bsd.pbi_ppid,
            "created":bsd.pbi_start_tvsec * 1_000_000 + bsd.pbi_start_tvusec,
            "image":String::from_utf8_lossy(&bytes),
            "running":true, "bytes":info.ptinfo.pti_resident_size,
        }));
        rss += info.ptinfo.pti_resident_size;
        times.insert(
            pid,
            info.ptinfo.pti_total_user + info.ptinfo.pti_total_system,
        );
        enqueue(Some(pid), &mut pending);
    }
    let mut scale = libc::mach_timebase_info_data_t { numer: 0, denom: 0 };
    // SAFETY: valid writable timebase structure.
    if times.is_empty() || unsafe { libc::mach_timebase_info(&mut scale) } != 0 {
        return None;
    }
    let ram = sysconf(libc::_SC_PHYS_PAGES)
        .zip(sysconf(libc::_SC_PAGESIZE))
        .map(|(pages, size)| 100.0 * rss as f64 / (pages * size) as f64);
    Some(Census {
        times,
        ram,
        seconds_per_tick: scale.numer as f64 / scale.denom as f64 / 1e9,
        rows,
    })
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn samples_child_in_another_session_without_following_its_parent() -> std::io::Result<()> {
    use std::{
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };

    // Keep the child alive on an empty pipe until both samples are taken.
    let mut cmd = Command::new("/bin/cat");
    cmd.stdin(Stdio::piped());
    // SAFETY: getpgrp has no preconditions. Only setsid is called after fork.
    let group_id = unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
        libc::getpgrp()
    };
    let mut child = cmd.spawn()?;
    let pid = child.id() as i32;
    let outer = group(group_id);
    let inner = group(pid);
    // wait closes stdin before reaping the child, even if a sample failed.
    let status = child.wait()?;
    assert!(status.success());
    let outer = outer.expect("test process group");
    assert!(
        outer
            .rows
            .iter()
            .any(|r| r["pid"] == pid && r["parent"] == std::process::id())
    );
    let outer = outer.times;
    let inner = inner.expect("child process group").times;
    assert_ne!(group_id, pid);
    assert!(outer.contains_key(&pid), "setsid child missing: {outer:?}");
    assert!(inner.contains_key(&pid));
    assert!(!inner.contains_key(&(std::process::id() as i32)));
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn matches_parent_across_sessions_and_counts_reaped_children() {
    let stat = b"44 (child ) \xff) S 40 41 42 7 8 9 10 11 12 13 2 3 4 5 18 19 20 21 22 23 77";
    assert_eq!(child_stat(stat, 40), Some((14, 77, 22)));
    assert_eq!(child_stat(stat, 41), None);
    assert_eq!(child_stat(stat, 42), None);
    // A final tick between exit and reap must not replace the last live RSS.
    assert_eq!(
        child_stat(
            b"44 (done) Z 40 41 42 7 8 9 10 11 12 13 2 3 4 5 18 19 20 21 22 23 0",
            40
        ),
        None
    );
}
