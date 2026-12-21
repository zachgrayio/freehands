//! One single-threaded Unix supervisor per managed command, before Tokio.
//! Only this process adopts or waits for arbitrary children. Never use
//! waitpid(-1) or process-wide signal handlers in the multithreaded agent.
use std::{
    io::{self, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

// stdin is a lease, never inherited by the workload. EOF covers parent
// death, runtime shutdown and cancellation, even if no destructor ran.
fn stop_requested(ms: i32, worker: bool) -> io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: exactly one writable pollfd, borrowed only for this call.
    let n = unsafe { libc::poll(&mut fd, 1, ms) };
    if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
        return Err(io::Error::last_os_error());
    }
    // Request POLLIN even for workers: some poll implementations do not
    // register a descriptor with an empty interest mask. Only the worker
    // consumes data. Avoid spinning if it is still processing a request.
    if worker && fd.revents == libc::POLLIN {
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
        return Ok(INTERRUPTED.load(Ordering::Relaxed));
    }
    Ok(n > 0 || INTERRUPTED.load(Ordering::Relaxed))
}

fn exited(pid: i32) -> io::Result<bool> {
    // SAFETY: initialized output; WNOWAIT pins the leader's identity until
    // after the last group signal. A recycled PID must never be targeted.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let rc = libc::waitid(
            libc::P_PID,
            pid as _,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        );
        if rc == 0 {
            return Ok(info.si_pid() == pid);
        }
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::Interrupted {
        Ok(false)
    } else {
        Err(e)
    }
}

fn signal(pid: i32, sig: i32) -> io::Result<()> {
    // SAFETY: a negative ID is our unreaped child's process group; a
    // positive one is a direct child of this single-threaded subreaper.
    if unsafe { libc::kill(pid, sig) } < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ESRCH) {
            return Err(err);
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
const CHILDREN: &str = "/proc/thread-self/children";

#[cfg(target_os = "linux")]
fn reap_orphans() -> io::Result<()> {
    // Reparenting can expose another generation (including setsid daemons)
    // after each kill. ECHILD, not an empty procfs read, proves completion.
    loop {
        // SAFETY: only children of this dedicated supervisor are eligible.
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if pid > 0 {
            continue;
        }
        if pid < 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::ECHILD) => return Ok(()),
                Some(libc::EINTR) => continue,
                _ => return Err(err),
            }
        }
        for field in std::fs::read_to_string(CHILDREN)?.split_whitespace() {
            let child = field.parse::<i32>().map_err(io::Error::other)?;
            if child > 1 {
                signal(child, libc::SIGKILL)?;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(target_os = "macos")]
#[path = "darwin.rs"]
mod darwin;
#[cfg(target_os = "macos")]
use darwin::{drain_group, wait};

// True means deadline expired, false means exit or cancellation.
#[cfg(target_os = "linux")]
fn wait(pid: i32, deadline: Option<Instant>) -> io::Result<bool> {
    while !exited(pid)? {
        let ms = match deadline {
            Some(end) => {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(true);
                }
                left.as_millis().clamp(1, 25) as i32
            }
            None => 50,
        };
        if stop_requested(ms, deadline.is_none())? {
            break;
        }
    }
    Ok(false)
}

fn prepare() -> io::Result<()> {
    // SAFETY: this is a fresh single-threaded helper. The handler only sets
    // an atomic flag. Caught dispositions reset to default on workload exec.
    unsafe {
        // Never inherit SIG_IGN for SIGCHLD: automatic reaping would
        // invalidate both WNOWAIT and the orphan ownership check.
        if libc::signal(libc::SIGCHLD, libc::SIG_DFL) == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            if libc::signal(sig, interrupt as *const () as libc::sighandler_t) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
        }
        // Unblock inherited signals after installing handlers. The child
        // inherits this empty mask across fork and exec.
        let mut mask = std::mem::zeroed();
        if libc::sigemptyset(&mut mask) != 0
            || libc::sigprocmask(libc::SIG_SETMASK, &mask, std::ptr::null_mut()) != 0
        {
            return Err(io::Error::last_os_error());
        }
        #[cfg(target_os = "linux")]
        if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(target_os = "linux")]
    std::fs::read(CHILDREN)?; // fail before launch if orphan tracking is unavailable
    Ok(())
}

fn isolate(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    let owner = std::process::id() as i32;
    // SAFETY: only direct syscalls between fork and exec. The supervisor
    // is single threaded. Check ppid after arming Linux's parent death
    // signal to close the race if the supervisor itself is killed.
    unsafe {
        cmd.pre_exec(move || {
            #[cfg(target_os = "linux")]
            {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != owner {
                    return Err(io::Error::from_raw_os_error(libc::ECHILD));
                }
            }
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn drain(child: &mut std::process::Child) -> io::Result<std::process::ExitStatus> {
    let pid = child.id() as i32;
    #[cfg(not(target_os = "macos"))]
    signal(-pid, libc::SIGKILL)?;
    #[cfg(target_os = "macos")]
    {
        // Darwin returns EPERM for killpg when the only member is a
        // zombie. Stop the leader first and let the group census below
        // decide whether there are descendants left to signal.
        if !exited(pid)?
            && let Err(e) = signal(pid, libc::SIGKILL)
            && !exited(pid)?
        {
            return Err(e);
        }
        // A worker suspended for the child census may still be completing
        // SIGSTOP when SIGKILL is queued. Wake it *after* the fatal signal;
        // the unreaped leader still pins this PID. Never resume before kill.
        if !exited(pid)? {
            let _ = signal(pid, libc::SIGCONT);
        }
        // Do not decide the group is empty while the leader can still fork.
        let start = Instant::now();
        let mut retry = Duration::from_millis(50);
        while !exited(pid)? {
            if start.elapsed() >= retry {
                if retry >= Duration::from_secs(2) {
                    eprintln!("Waiting for group leader {pid} to exit after SIGKILL");
                }
                let _ = signal(pid, libc::SIGKILL);
                let _ = signal(pid, libc::SIGCONT);
                retry = retry.saturating_mul(2);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        drain_group(pid)?;
    }
    let status = child.wait()?;
    #[cfg(target_os = "linux")]
    reap_orphans()?;
    Ok(status)
}

// Until the PID is published the stream is binary, even if setup fails
// before spawn. Jobs and persistent workers use the same errno frame.
fn startup_error(mut pipe: impl Write, error: &io::Error) -> io::Result<()> {
    pipe.write_all(&0u32.to_be_bytes())?;
    pipe.write_all(&error.raw_os_error().unwrap_or(libc::EIO).to_be_bytes())?;
    pipe.flush()
}

// Unlike a job, the worker reads requests from stdin. Poll only for hangup:
// the supervisor must never consume a request or inject bytes into stdout.
pub(super) fn worker(probe: bool) -> io::Result<()> {
    let mut started = false;
    run_worker(&mut started, probe).inspect_err(|e| {
        if !probe && !started {
            let _ = startup_error(io::stderr().lock(), e);
        }
    })
}
fn run_worker(started: &mut bool, probe: bool) -> io::Result<()> {
    prepare()?;
    if stop_requested(0, true)? {
        return Ok(());
    }
    let mut args = std::env::args_os().skip(2);
    let mut cmd = Command::new(args.next().ok_or(io::ErrorKind::InvalidInput)?);
    cmd.args(args).stderr(if probe {
        Stdio::inherit()
    } else {
        Stdio::null()
    });
    // Adopt helper grandchildren in the worker while it is alive, so it
    // can reap them between cells. The supervisor remains the final backstop.
    #[cfg(target_os = "linux")]
    // SAFETY: only prctl is called between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    isolate(&mut cmd);
    let mut child = cmd.spawn()?;
    let result = (|| -> io::Result<()> {
        *started = true;
        if !probe {
            io::stderr().write_all(&child.id().to_be_bytes())?;
        }
        wait(child.id() as i32, None)?;
        Ok(())
    })();
    #[cfg(target_os = "macos")]
    if probe || !INTERRUPTED.load(Ordering::Relaxed) {
        // An idle worker or a prompt/check probe exits on EOF. Don't race
        // shutdown with SIGSTOP. A host that dies can also close the lease;
        // still freeze and census any worker that doesn't exit promptly.
        let start = Instant::now();
        while !exited(child.id() as i32)? {
            if start.elapsed() >= Duration::from_millis(100) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[cfg(target_os = "macos")]
    if !probe && !exited(child.id() as i32)? {
        darwin::stop_helpers(child.id() as i32);
    }
    drain(&mut child)?;
    result
}

// stderr belongs to the user command. Keep supervisor diagnostics on
// the separate control stream, including failed cleanup after launch.
pub(super) fn run() -> io::Result<()> {
    let mut started = false;
    match run_job(&mut started) {
        Err(e) if !started => startup_error(io::stdout().lock(), &e),
        result => result.inspect_err(|error| {
            let _ = writeln!(io::stdout().lock(), "{error}");
        }),
    }
}

fn run_job(started: &mut bool) -> io::Result<()> {
    let mut args = std::env::args_os().skip(2);
    let seconds = args
        .next()
        .and_then(|v| v.to_str()?.parse::<u64>().ok())
        .filter(|v| (1..=86400).contains(v))
        .ok_or(io::ErrorKind::InvalidInput)?;
    let program = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    prepare()?;
    if stop_requested(0, false)? {
        return Ok(());
    }
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(io::stderr().as_fd().try_clone_to_owned()?);
    isolate(&mut cmd);
    let mut reply = io::stdout().lock();
    let mut child = cmd.spawn()?;
    *started = true;
    let pid = child.id() as i32;
    // From this point every path runs cleanup, including a broken reply pipe.
    let result = (|| -> io::Result<bool> {
        reply.write_all(&child.id().to_be_bytes())?;
        reply.flush()?;
        let deadline = Instant::now() + Duration::from_secs(seconds);
        if wait(pid, Some(deadline))? {
            signal(-pid, libc::SIGTERM)?;
            let grace = std::env::var("FREEHANDS_JOB_GRACE_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(250)
                .min(3000);
            wait(pid, Some(Instant::now() + Duration::from_millis(grace)))?;
            return Ok(true);
        }
        Ok(false)
    })();
    let status =
        drain(&mut child).map_err(|e| io::Error::other(format!("draining group {pid}: {e}")))?;
    let timed_out = result.map_err(|e| io::Error::other(format!("waiting for {pid}: {e}")))?;
    // Include fast commands which finish between live sampler ticks. These
    // counters are scoped to the children of this one dedicated supervisor.
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the entire buffer on success.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        usage.assume_init()
    };
    let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    let cpu = seconds(usage.ru_utime) + seconds(usage.ru_stime);
    let rss = usage.ru_maxrss as u64 * if cfg!(target_os = "linux") { 1024 } else { 1 };
    reply.write_all(&status.code().unwrap_or(-1).to_be_bytes())?;
    reply.write_all(&[u8::from(timed_out)])?;
    reply.write_all(&cpu.to_be_bytes())?;
    reply.write_all(&rss.to_be_bytes())?;
    reply.flush()
}

#[test]
fn prelaunch_errors_use_pid_sentinel_and_errno() -> io::Result<()> {
    let mut frame = vec![];
    startup_error(&mut frame, &io::Error::from_raw_os_error(libc::EACCES))?;
    assert_eq!(
        frame,
        [0u32.to_be_bytes(), libc::EACCES.to_be_bytes()].concat()
    );
    Ok(())
}
