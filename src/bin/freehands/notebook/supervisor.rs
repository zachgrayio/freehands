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
fn drain_group(pid: i32) -> io::Result<()> {
    // Leave the leader waitable while checking for other group members.
    // Re-send SIGKILL to cover forks racing the first signal.
    loop {
        let mut members = [0i32; 2];
        // SAFETY: the kernel takes the writable capacity in bytes.
        let n = unsafe {
            libc::proc_listpgrppids(
                pid,
                members.as_mut_ptr().cast(),
                size_of_val(&members) as i32,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 || (n == 1 && members[0] == pid) {
            return Ok(());
        }
        signal(-pid, libc::SIGKILL)?;
        std::thread::sleep(Duration::from_millis(5));
    }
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
    signal(-pid, libc::SIGKILL)?;
    #[cfg(target_os = "macos")]
    {
        // Do not decide the group is empty while the leader can still fork.
        while !exited(pid)? {
            std::thread::sleep(Duration::from_millis(1));
        }
        drain_group(pid)?;
    }
    let status = child.wait()?;
    #[cfg(target_os = "linux")]
    reap_orphans()?;
    Ok(status)
}

// Unlike a job, the worker reads requests from stdin. Poll only for hangup:
// the supervisor must never consume a request or inject bytes into stdout.
pub(super) fn worker() -> io::Result<()> {
    prepare()?;
    if stop_requested(0, true)? {
        return Ok(());
    }
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--internal-ocaml").stderr(Stdio::null());
    isolate(&mut cmd);
    let mut child = cmd.spawn()?;
    let result = (|| -> io::Result<()> {
        io::stderr().write_all(&child.id().to_be_bytes())?;
        while !exited(child.id() as i32)? && !stop_requested(50, true)? {}
        Ok(())
    })();
    drain(&mut child)?;
    result
}

pub(super) fn run() -> io::Result<()> {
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
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            reply.write_all(&0u32.to_be_bytes())?;
            return reply.write_all(&error.raw_os_error().unwrap_or(libc::EIO).to_be_bytes());
        }
    };
    let pid = child.id() as i32;
    // From this point every path runs cleanup, including a broken reply pipe.
    let result = (|| -> io::Result<bool> {
        reply.write_all(&child.id().to_be_bytes())?;
        reply.flush()?;
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while !exited(pid)? {
            if Instant::now() >= deadline {
                signal(-pid, libc::SIGTERM)?;
                let grace = Instant::now() + Duration::from_millis(250);
                while Instant::now() < grace && !exited(pid)? && !stop_requested(10, false)? {}
                return Ok(true);
            }
            if stop_requested(25, false)? {
                break;
            }
        }
        Ok(false)
    })();
    let status = drain(&mut child)?;
    reply.write_all(&status.code().unwrap_or(-1).to_be_bytes())?;
    reply.write_all(&[u8::from(result?)])?;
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
    reply.write_all(&cpu.to_be_bytes())?;
    reply.write_all(&rss.to_be_bytes())?;
    reply.flush()
}
