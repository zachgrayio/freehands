//! Publish session IDs in shared memory from the child, after setsid and
//! before exec. A fork racing owner death must publish first and then check
//! its parent: if the cleaner could have missed it, it must not run.
use super::{CommandWrap, Writers, io};
use std::{
    ffi::CString,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    ptr::null_mut,
    sync::atomic::{AtomicI32, Ordering},
};

// A wave has many children. Never overwrite a slot on overflow.
type Slots = [AtomicI32; 1024];
const LEN: usize = size_of::<Slots>();
fn name(id: u64) -> CString {
    CString::new(format!("/fh-w-{id:016x}")).expect("hex identifier")
}

#[derive(Debug)]
struct Mapping(usize);
impl Mapping {
    fn open(id: u64, create: bool) -> io::Result<Self> {
        let name = name(id);
        let flags = if create {
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR
        } else {
            libc::O_RDONLY
        };
        // SAFETY: NUL-terminated name. The returned descriptor is uniquely owned.
        let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0o600) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful shm_open above.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let setup = || {
            let fd = fd.as_raw_fd();
            // SAFETY: only the exclusive creator sizes the new zero-filled mapping.
            if create && unsafe { libc::ftruncate(fd, LEN as _) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut stat = std::mem::MaybeUninit::uninit();
            // SAFETY: successful fstat initializes the entire stat structure.
            if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fstat succeeded above.
            if unsafe { stat.assume_init() }.st_size < LEN as _ {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let prot = if create {
                libc::PROT_READ | libc::PROT_WRITE
            } else {
                libc::PROT_READ
            };
            // SAFETY: size checked above. The mapping outlives the descriptor.
            let ptr = unsafe { libc::mmap(null_mut(), LEN, prot, libc::MAP_SHARED, fd, 0) };
            if ptr == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(ptr as usize))
        };
        setup().inspect_err(|_| {
            if create {
                retire(id);
            }
        })
    }
    fn slots(&self) -> &Slots {
        // SAFETY: page-aligned, initialized, fixed-size mapping; only atomic
        // accesses. The owner never truncates or reuses a published mapping.
        unsafe { &*(self.0 as *const Slots) }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: unique owner of this mapping and its original length.
        unsafe {
            libc::munmap(self.0 as *mut _, LEN);
        }
    }
}

// The Windows session job is independent of the roster. On Unix keep an
// equivalent lookup from the physical node to its one admitted command,
// outside iceoryx. It survives SIGKILL, but not reboot. Use a separate tag
// from the random command IDs so cleanup can never unlink a command slot.
pub(crate) struct Owner {
    key: u64,
    map: Mapping,
}
impl Owner {
    fn key(instance: [u8; 16]) -> u64 {
        use sha2::{Digest, Sha256};
        let bytes = Sha256::digest(instance);
        0xf200_0000_0000_0000
            | (u64::from_be_bytes(bytes[..8].try_into().expect("SHA-256 prefix")) & super::MASK)
    }
    pub(crate) fn new(instance: [u8; 16]) -> io::Result<Self> {
        let key = Self::key(instance);
        Ok(Self {
            key,
            map: Mapping::open(key, true)?,
        })
    }
    pub(crate) fn publish(&self, command: u64) {
        self.map.command().store(command, Ordering::Release);
    }
    pub(crate) fn command(instance: [u8; 16]) -> io::Result<Option<u64>> {
        match Mapping::open(Self::key(instance), false) {
            Ok(map) => Ok(Some(map.command().load(Ordering::Acquire))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub(crate) fn retire(instance: [u8; 16]) {
        retire(Self::key(instance));
    }
}
impl Mapping {
    fn command(&self) -> &std::sync::atomic::AtomicU64 {
        // SAFETY: page aligned, length checked; owner mappings only ever
        // access this first word, not the child slots used by commands.
        unsafe { &*(self.0 as *const std::sync::atomic::AtomicU64) }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        retire(self.key);
    }
}

#[derive(Debug)]
pub(super) struct Group {
    id: u64,
    map: Mapping,
}
impl Group {
    pub(super) fn create(id: u64, _: uuid::Uuid) -> io::Result<Self> {
        Ok(Self {
            id,
            map: Mapping::open(id, true)?,
        })
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        retire(self.id);
    }
}
pub(super) fn retire(id: u64) {
    // SAFETY: valid NUL-terminated name; concurrent unlink is harmless.
    unsafe {
        libc::shm_unlink(name(id).as_ptr());
    }
}

#[derive(Debug)]
struct Attach(Vec<Writers>);
impl process_wrap::tokio::CommandWrapper for Attach {
    fn pre_spawn(&mut self, cmd: &mut tokio::process::Command, _: &CommandWrap) -> io::Result<()> {
        let groups = self.0.clone();
        let owner = std::process::id() as i32;
        // SAFETY: runs after ProcessSession's setsid. No allocation, locks,
        // destructors or non-async-signal-safe syscalls in the forked child.
        unsafe {
            cmd.pre_exec(move || {
                let pid = libc::getpid();
                for g in &groups {
                    if !g.group.map.slots().iter().any(|slot| {
                        slot.compare_exchange(0, pid, Ordering::SeqCst, Ordering::Relaxed)
                            .is_ok()
                    }) {
                        return Err(io::Error::from_raw_os_error(libc::E2BIG));
                    }
                }
                if libc::getppid() != owner {
                    return Err(io::Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
        Ok(())
    }
}
pub(super) fn attach(cmd: &mut CommandWrap, groups: &[Writers]) {
    cmd.wrap(Attach(groups.to_vec()));
}

pub(super) fn quiet(id: u64, _: uuid::Uuid) -> io::Result<bool> {
    let map = Mapping::open(id, false)?;
    let mut sessions = Vec::new();
    for slot in map.slots() {
        let pid = slot.load(Ordering::SeqCst);
        if pid == 0 {
            continue;
        }
        if pid <= 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        sessions.push(pid);
    }
    if sessions.is_empty() {
        return Ok(true);
    }
    // A session leader may already have exited. Never probe only its PID.
    #[cfg(target_os = "linux")]
    if !sessions_quiet(&sessions, None)? {
        return Ok(false);
    }
    #[cfg(not(target_os = "linux"))]
    for pid in sessions {
        // SAFETY: signal 0 only probes existence of the isolated process group.
        if unsafe { libc::kill(-pid, 0) } == 0 {
            return Ok(false);
        }
        let e = io::Error::last_os_error();
        // A group can exist without any signalable members during teardown.
        // EPERM is evidence of a busy group, never proof of quiescence.
        if e.raw_os_error() == Some(libc::EPERM) {
            return Ok(false);
        }
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e);
        }
    }
    Ok(true)
}

pub(super) fn reuse(pid: u32, groups: &[Writers]) -> io::Result<()> {
    for g in groups {
        if !g.group.map.slots().iter().any(|slot| {
            slot.compare_exchange(0, pid as i32, Ordering::SeqCst, Ordering::Relaxed)
                .is_ok()
        }) {
            return Err(io::Error::from_raw_os_error(libc::E2BIG));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn sessions_quiet(sessions: &[i32], exclude: Option<i32>) -> io::Result<bool> {
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        if exclude.is_some_and(|leader| {
            entry
                .file_name()
                .to_str()
                .and_then(|v| v.parse::<i32>().ok())
                == Some(leader)
        }) {
            continue;
        }
        let stat = match std::fs::read(entry.path().join("stat")) {
            Ok(bytes) => bytes,
            // Concurrent workers can exit between listing /proc, opening
            // stat (ENOENT) and reading the already-open file (ESRCH).
            Err(e)
                if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        let end = stat
            .iter()
            .rposition(|&c| c == b')')
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut fields = std::str::from_utf8(&stat[end + 1..])
            .map_err(|_| io::ErrorKind::InvalidData)?
            .split_ascii_whitespace();
        if matches!(fields.next(), Some("Z" | "X")) {
            continue;
        }
        let sid = fields
            .nth(2)
            .and_then(|v| v.parse::<i32>().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        if sessions.contains(&sid) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
pub(in crate::shell) fn alone(leader: i32) -> io::Result<bool> {
    if !sessions_quiet(&[leader], Some(leader))? {
        return Ok(false);
    }
    // A native plugin can start a new session. A setsid child is absent from
    // the session census but is still owned by this worker (a subreaper).
    // Check every thread, including the one which adopted an orphan.
    for thread in std::fs::read_dir(format!("/proc/{leader}/task"))? {
        let path = thread?.path().join("children");
        match std::fs::read(path) {
            Ok(ids) if !ids.is_empty() => return Ok(false),
            Ok(_) => (),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) => {
            }
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

#[cfg(target_os = "macos")]
pub(in crate::shell) fn alone(leader: i32) -> io::Result<bool> {
    let mut pids = [0i32; 2];
    // SAFETY: the array is writable and the supplied capacity is in bytes.
    let n = unsafe {
        libc::proc_listpgrppids(leader, pids.as_mut_ptr().cast(), size_of_val(&pids) as i32)
    };
    let group_only = n == 1 && pids[0] == leader;
    if !group_only {
        return Ok(false);
    }
    // A detached direct child is invisible to the group query. A busy
    // census sends the supervisor a cleanup request before worker Drain.
    let mut child = 0i32;
    // SAFETY: one writable PID slot suffices to detect a nonempty list.
    let children = unsafe {
        libc::proc_listchildpids(leader, (&raw mut child).cast(), size_of::<i32>() as i32)
    };
    if children < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(children == 0)
}
