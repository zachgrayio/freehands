//! Darwin keeps the group leader waitable while we drain its group. Never
//! reap it on receipt of NOTE_EXIT: its PID protects against group ID reuse.
use super::*;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

fn event(ident: usize, filter: i16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags: libc::EV_ADD
            | libc::EV_ENABLE
            | if filter == libc::EVFILT_READ {
                libc::EV_CLEAR
            } else {
                0
            },
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

pub(super) fn wait(pid: i32, deadline: Option<Instant>) -> io::Result<bool> {
    // SAFETY: take ownership of the new descriptor exactly once.
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: kqueue returned a new, non-negative descriptor.
    let queue = unsafe { OwnedFd::from_raw_fd(fd) };
    // Edge-triggered: stdin may also carry interpreter requests. Only the
    // interpreter consumes them. Cancellation and parent death deliver EOF.
    let changes = [
        event(pid as usize, libc::EVFILT_PROC, libc::NOTE_EXIT),
        event(0, libc::EVFILT_READ, 0),
        event(libc::SIGINT as usize, libc::EVFILT_SIGNAL, 0),
        event(libc::SIGTERM as usize, libc::EVFILT_SIGNAL, 0),
        event(libc::SIGHUP as usize, libc::EVFILT_SIGNAL, 0),
    ];
    // Register before testing the interrupt flag. Otherwise a signal
    // between the flag check and kevent could leave an idle worker asleep.
    // SAFETY: no output events requested; changes remains live throughout.
    if unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            changes.as_ptr(),
            changes.len() as _,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    } < 0
    {
        let error = io::Error::last_os_error();
        if INTERRUPTED.load(Ordering::Relaxed) || exited(pid)? {
            return Ok(false);
        }
        return Err(io::Error::other(format!(
            "registering exit events: {error}"
        )));
    }
    loop {
        if INTERRUPTED.load(Ordering::Relaxed) || exited(pid)? {
            return Ok(false);
        }
        // NOTE_EXIT can race registration for prompt-only workers. Don't
        // sleep indefinitely on a shared, edge-triggered request pipe if the
        // worker consumes EOF first. Recheck WNOWAIT on a bounded interval.
        let mut delay = Duration::from_millis(250);
        if let Some(end) = deadline {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(true);
            }
            delay = delay.min(left);
        }
        let timeout = libc::timespec {
            tv_sec: 0,
            tv_nsec: delay.subsec_nanos() as _,
        };
        let mut events = changes;
        // SAFETY: both arrays have five entries, timeout lives through call.
        let n = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as _,
                &timeout,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        for ev in &events[..n as usize] {
            if ev.flags & libc::EV_ERROR != 0 {
                if exited(pid)? {
                    return Ok(false);
                }
                return Err(io::Error::from_raw_os_error(ev.data as i32));
            }
            if ev.filter == libc::EVFILT_SIGNAL
                || ev.flags & libc::EV_EOF != 0
                || (ev.filter == libc::EVFILT_PROC
                    && ev.ident == pid as usize
                    && ev.fflags & libc::NOTE_EXIT != 0)
            {
                return Ok(false);
            }
        }
    }
}

// Fetch actual bytes, not the padded size estimate returned by a null
// sysctl query. The unreaped leader is necessarily in its own group; the
// group must contain exactly one kernel record before we can release it.
fn records(kind: i32, pid: i32, buf: &mut Vec<u8>) -> io::Result<usize> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, kind, pid];
    loop {
        let mut len = buf.len();
        // SAFETY: four selectors, writable byte buffer, no new value.
        if unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                4,
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } == 0
        {
            if len == 0 {
                return Err(io::Error::other("Missing unreaped group leader"));
            }
            return Ok(len);
        }
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if e.raw_os_error() != Some(libc::ENOMEM) || buf.len() >= 64 << 20 {
            return Err(e);
        }
        buf.resize(buf.len() * 2, 0);
    }
}

pub(super) fn drain_group(pid: i32) -> io::Result<()> {
    let mut buf = vec![0; 4096];
    // Size a single record using our own live process. The group query
    // below still includes the zombie, but a PID-only query may not.
    let one = records(libc::KERN_PROC_PID, std::process::id() as i32, &mut buf)?;
    let mut denied_since = None;
    while records(libc::KERN_PROC_PGRP, pid, &mut buf)? != one {
        match signal(-pid, libc::SIGKILL) {
            Ok(()) => denied_since = None,
            // A killed descendant is still counted until launchd reaps it.
            // No live target means killpg can return EPERM during that gap.
            // Retry the census, never infer success from the signal result.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                if denied_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2)
                {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// Stop the worker before taking a child census: once stopped it cannot
/// spawn more helpers or reap and recycle the PIDs we are about to signal.
/// Always let the normal group teardown proceed if this census fails.
pub(super) fn stop_helpers(pid: i32) {
    if signal(pid, libc::SIGSTOP).is_err() {
        return;
    }
    for _ in 0..100 {
        // SAFETY: only observe our own child, never reap the group leader.
        let stopped = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                pid as _,
                &mut info,
                libc::WSTOPPED | libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) != 0
            {
                return;
            }
            if info.si_pid() == pid && info.si_code != libc::CLD_STOPPED {
                // Already exited. Leave the leader waitable for drain_group.
                return;
            }
            info.si_pid() == pid
        };
        if stopped {
            let mut children = vec![0i32; 256];
            loop {
                // SAFETY: libproc accepts a writable array and its size in bytes.
                let n = unsafe {
                    libc::proc_listchildpids(
                        pid,
                        children.as_mut_ptr().cast(),
                        size_of_val(children.as_slice()) as i32,
                    )
                };
                if n < 0 {
                    return;
                }
                if (n as usize) < children.len() || children.len() >= 65536 {
                    children.truncate(n as usize);
                    break;
                }
                children.resize(children.len() * 2, 0);
            }
            for child in children.into_iter().filter(|&c| c > 1) {
                if !matches!(exited(pid), Ok(false)) {
                    return;
                }
                let _ = signal(child, libc::SIGKILL);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
