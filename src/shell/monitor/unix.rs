use super::{ChildWrapper, Reading};

pub(super) struct Sampler {
    leader: u32,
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
        tokio::task::spawn_blocking(move || {
            let mut ticks = 0u64;
            let mut pages = 0u64;
            let mut found = false;
            for entry in std::fs::read_dir("/proc").ok()?.flatten() {
                if !entry
                    .file_name()
                    .as_encoded_bytes()
                    .iter()
                    .all(u8::is_ascii_digit)
                {
                    continue;
                }
                // A process can disappear at any point. The comm field need not be UTF-8.
                if let Ok(stat) = std::fs::read(entry.path().join("stat"))
                    && let Some((time, rss)) = session_stat(&stat, leader)
                {
                    ticks += time;
                    pages += rss;
                    found = true;
                }
            }
            if !found {
                return None;
            }
            Some(Reading {
                cpu: ticks as f64 / sysconf(libc::_SC_CLK_TCK)? as f64 / cpus,
                ram: sysconf(libc::_SC_PHYS_PAGES).map(|all| 100.0 * pages as f64 / all as f64),
            })
        })
        .await
        .ok()?
    }
}

#[cfg(target_os = "linux")]
fn session_stat(stat: &[u8], session: u32) -> Option<(u64, u64)> {
    // Fields following the final ')' start at 3 (state). Match field 6
    // (session), not the direct parent or a potentially different group.
    let tail = &stat[stat.iter().rposition(|&b| b == b')')? + 1..];
    let mut fields = std::str::from_utf8(tail).ok()?.split_ascii_whitespace();
    if fields.nth(3)?.parse::<u32>().ok()? != session {
        return None;
    }
    // 14..17: user, kernel and reaped child times. 24: resident pages.
    let ticks = fields.nth(7)?.parse::<u64>().ok()?
        + fields.next()?.parse::<u64>().ok()?
        + fields.next()?.parse::<u64>().ok()?
        + fields.next()?.parse::<u64>().ok()?;
    Some((ticks, fields.nth(6)?.parse().ok()?))
}

#[cfg(target_os = "macos")]
impl Sampler {
    pub(super) async fn sample(&mut self) -> Option<Reading> {
        let leader = self.leader as i32;
        let (times, ram, seconds_per_tick) = tokio::task::spawn_blocking(move || group(leader))
            .await
            .ok()??;
        // A PID disappearing from the process group must not subtract the
        // CPU it consumed from the next sample.
        for (pid, ticks) in &times {
            self.ticks += ticks.saturating_sub(self.previous.get(pid).copied().unwrap_or(0));
        }
        self.previous = times;
        Some(Reading {
            cpu: self.ticks as f64 * seconds_per_tick / self.cpus,
            ram,
        })
    }
}

#[cfg(target_os = "macos")]
#[allow(deprecated)] // Mach timebase is needed for proc_taskinfo on Apple silicon.
fn group(leader: i32) -> Option<(std::collections::HashMap<i32, u64>, Option<f64>, f64)> {
    let mut pids = vec![0i32; 64];
    loop {
        let bytes = (pids.len() * size_of::<i32>()).try_into().ok()?;
        // SAFETY: writable array of pid_t, capacity specified in bytes.
        let n = unsafe { libc::proc_listpgrppids(leader, pids.as_mut_ptr().cast(), bytes) };
        if n <= 0 {
            return None;
        }
        if (n as usize) < pids.len() {
            pids.truncate(n as usize);
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }
    let mut times = std::collections::HashMap::new();
    let mut rss = 0;
    for pid in pids {
        let mut task = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
        let size = size_of::<libc::proc_taskinfo>() as i32;
        // SAFETY: only read a full PROC_PIDTASKINFO response for this group.
        let info = unsafe {
            if libc::getpgid(pid) != leader
                || libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTASKINFO,
                    0,
                    task.as_mut_ptr().cast(),
                    size,
                ) != size
            {
                continue;
            }
            task.assume_init()
        };
        rss += info.pti_resident_size;
        times.insert(pid, info.pti_total_user + info.pti_total_system);
    }
    let mut scale = libc::mach_timebase_info_data_t { numer: 0, denom: 0 };
    // SAFETY: valid writable timebase structure.
    if times.is_empty() || unsafe { libc::mach_timebase_info(&mut scale) } != 0 {
        return None;
    }
    let ram = sysconf(libc::_SC_PHYS_PAGES)
        .zip(sysconf(libc::_SC_PAGESIZE))
        .map(|(pages, size)| 100.0 * rss as f64 / (pages * size) as f64);
    Some((times, ram, scale.numer as f64 / scale.denom as f64 / 1e9))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn matches_session_not_parent_and_counts_reaped_children() {
    let stat = b"44 (child ) \xff) S 40 41 42 7 8 9 10 11 12 13 2 3 4 5 18 19 20 21 22 23 77";
    assert_eq!(session_stat(stat, 42), Some((14, 77)));
    assert_eq!(session_stat(stat, 40), None);
    assert_eq!(session_stat(stat, 41), None);
}
