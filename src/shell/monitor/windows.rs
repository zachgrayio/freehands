use super::{ChildWrapper, Reading};
use process_wrap::tokio::{JobObjectChild, JobObjectHandle};
use std::{
    any::Any,
    os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::HANDLE,
    System::{
        JobObjects::{
            IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_BASIC_PROCESS_ID_LIST, JobObjectBasicAccountingInformation,
            JobObjectBasicProcessIdList, QueryInformationJobObject,
        },
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{
            ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, OpenProcess,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

pub(super) struct Sampler {
    job: JobObjectHandle,
    cpus: u32,
    memory: u64,
    pub(super) members: super::Members,
}

impl Sampler {
    pub(super) fn new(child: &dyn ChildWrapper) -> Option<Self> {
        let job = (child as &dyn Any)
            .downcast_ref::<JobObjectChild>()?
            .job_handle()
            .clone();
        let mut info = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: info is a writable, size-initialized Win32 structure.
        let cpus = unsafe {
            GlobalMemoryStatusEx(&mut info);
            GetActiveProcessorCount(ALL_PROCESSOR_GROUPS)
        };
        (cpus != 0).then_some(Self {
            job,
            cpus,
            memory: info.ullTotalPhys,
            members: Default::default(),
        })
    }

    pub(super) async fn sample(&mut self) -> Option<Reading> {
        // Do not give a detached worker a job handle: keeping the last handle
        // alive would defer KillOnDrop. Only query members of this job.
        let job = self.job.as_handle().as_raw_handle();
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the job is live and the buffer matches the information class.
        if unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        } == 0
        {
            return None;
        }
        // Job accounting includes CPU charged to already-exited children, in 100 ns units.
        let cpu = (info.TotalUserTime + info.TotalKernelTime) as f64 / 1e7 / self.cpus as f64;
        self.members.rows.clear();
        let ram = working_set(
            job,
            info.ActiveProcesses as usize,
            self.cpus,
            &mut self.members,
        )
        .filter(|_| self.memory > 0)
        .map(|bytes| 100.0 * bytes as f64 / self.memory as f64);
        Some(Reading { cpu, ram })
    }
}

pub(in crate::shell) fn totals(child: &dyn ChildWrapper) -> Option<super::Totals> {
    use windows_sys::Win32::System::JobObjects::{
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    };
    let job = (child as &dyn Any)
        .downcast_ref::<JobObjectChild>()?
        .job_handle()
        .as_handle()
        .as_raw_handle();
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: the owned job remains open after exit. Both output buffers
    // match the query class and size and contain no borrowed pointers.
    unsafe {
        if QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        ) == 0
            || QueryInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                size_of_val(&limits) as u32,
                null_mut(),
            ) == 0
        {
            return None;
        }
    }
    Some(super::Totals {
        cpu_seconds: (info.TotalUserTime + info.TotalKernelTime) as f64 / 1e7,
        peak_bytes: limits.PeakJobMemoryUsed as u64,
    })
}

fn pids(job: HANDLE, active: usize) -> Option<Vec<usize>> {
    // JOBOBJECT_BASIC_PROCESS_ID_LIST: two DWORDs, then a variable ULONG_PTR
    // array. Leave room for processes created between the two queries.
    const HEADER: usize = 8 / size_of::<usize>();
    let mut buf = vec![0usize; HEADER + active + 16];
    // SAFETY: pointer-aligned storage, with enough space for header and IDs.
    let count = unsafe {
        let list = buf.as_mut_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
        if QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            list.cast(),
            (buf.len() * size_of::<usize>()).try_into().ok()?,
            null_mut(),
        ) == 0
        {
            return None;
        }
        (*list).NumberOfProcessIdsInList as usize
    };
    buf.truncate(HEADER + count);
    buf.drain(..HEADER);
    Some(buf)
}

// Job accounting can reach zero while the last process is still exiting.
// Pin the current members *before* TerminateJobObject removes them from the
// list. The normal group wait still covers processes born during shutdown.
pub(in crate::shell) fn pin_members(child: &dyn ChildWrapper) -> Vec<OwnedHandle> {
    use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
    let Some(group) = (child as &dyn Any).downcast_ref::<JobObjectChild>() else {
        return Vec::new();
    };
    let job = group.job_handle().as_handle().as_raw_handle();
    let ids = [16, 256, 4096, 65536]
        .into_iter()
        .find_map(|size| pids(job, size));
    ids.unwrap_or_default()
        .into_iter()
        .filter_map(|pid| {
            let pid = u32::try_from(pid).ok()?;
            // SAFETY: the child owns the job, and the query uses an owned handle,
            // not a PID that could have been reused since we enumerated the job.
            unsafe {
                let raw = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                );
                if raw.is_null() {
                    return None;
                }
                let process = OwnedHandle::from_raw_handle(raw);
                let mut member = 0;
                (IsProcessInJob(raw, job, &mut member) != 0 && member != 0).then_some(process)
            }
        })
        .collect()
}

pub(in crate::shell) async fn join_members(pins: Vec<OwnedHandle>) -> std::io::Result<()> {
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{INFINITE, WaitForSingleObject},
    };
    if pins.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        for process in pins {
            // SAFETY: only called after the private job has drained. The
            // SYNCHRONIZE handle stays owned until the wait returns.
            if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    })
    .await?
}

// A launcher may own the job's initial PID while the interpreter owns the
// protocol. Pin exactly one verified process before sending any user code.
pub(in crate::shell) fn interpreter(child: &dyn ChildWrapper, pid: u32) -> Option<OwnedHandle> {
    let job = (child as &dyn Any)
        .downcast_ref::<JobObjectChild>()?
        .job_handle();
    let mut member = 0;
    // SAFETY: own the returned handle once and verify it against the private job.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let handle = OwnedHandle::from_raw_handle(h);
        (IsProcessInJob(h, job.as_handle().as_raw_handle(), &mut member) != 0 && member != 0)
            .then_some(handle)
    }
}

// Compare identities, not counts: the console host can start or exit
// between cells. Only exempt the actual system executable, never a basename.
pub(in crate::shell) fn notebook_members(
    child: &dyn ChildWrapper,
    interpreter: Option<&OwnedHandle>,
    terminate: bool,
) -> Option<Vec<String>> {
    use windows_sys::Win32::System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess},
    };
    let leader = child.id()? as usize;
    let job = (child as &dyn Any)
        .downcast_ref::<JobObjectChild>()?
        .job_handle()
        .as_handle()
        .as_raw_handle();
    let mut path = [0u16; 1024];
    // SAFETY: capacity is in UTF-16 code units.
    let n = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if n == 0 || n >= path.len() {
        return None;
    }
    let console = format!(r"{}\conhost.exe", String::from_utf16_lossy(&path[..n]));
    let ids = pids(job, 256)?;
    if !ids.contains(&leader) {
        return None;
    }
    let interpreter = match interpreter {
        Some(handle) => {
            // SAFETY: the verified handle remains open for the worker lifetime.
            let id = unsafe {
                windows_sys::Win32::System::Threading::GetProcessId(handle.as_raw_handle())
            } as usize;
            if !ids.contains(&id) {
                return None;
            }
            id
        }
        None => leader,
    };
    let mut extra = Vec::new();
    for pid in ids.into_iter().filter(|&p| p != leader && p != interpreter) {
        let mut member = 0;
        let mut len = path.len() as u32;
        let handle;
        // SAFETY: the query handle is uniquely owned and membership is
        // rechecked before accessing image information. Fail closed on races.
        unsafe {
            let rights = if terminate { PROCESS_TERMINATE } else { 0 };
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | rights, 0, pid as u32);
            if h.is_null() {
                return None;
            }
            handle = OwnedHandle::from_raw_handle(h);
            if IsProcessInJob(h, job, &mut member) == 0
                || member == 0
                || QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len) == 0
            {
                return None;
            }
        }
        let image = String::from_utf16_lossy(&path[..len as usize]);
        if !image.eq_ignore_ascii_case(&console) {
            if terminate {
                // SAFETY: use the same open handle we verified against this
                // worker's private job. Never reopen a potentially reused PID.
                // Termination is asynchronous; the caller rechecks membership
                // even if the process raced us to exit.
                unsafe {
                    TerminateProcess(handle.as_raw_handle(), 1);
                }
            }
            extra.push(format!("{} ({pid})", image.rsplit('\\').next()?));
        }
    }
    Some(extra)
}

fn working_set(job: HANDLE, active: usize, cpus: u32, members: &mut super::Members) -> Option<u64> {
    let mut total = 0;
    let mut found = false;
    for pid in pids(job, active)? {
        let mut stats = PROCESS_MEMORY_COUNTERS::default();
        let mut member = 0;
        // SAFETY: own each successful OpenProcess once. Check for PID reuse
        // before reading the working set into the correctly sized buffer.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
            if handle.is_null() {
                continue;
            }
            let _owned = OwnedHandle::from_raw_handle(handle);
            if IsProcessInJob(handle, job, &mut member) != 0
                && member != 0
                && K32GetProcessMemoryInfo(
                    handle,
                    &mut stats,
                    size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                ) != 0
            {
                if let Some(mut row) = process_info(handle, pid, stats.WorkingSetSize, cpus) {
                    let key = (pid as u64, row["created"].as_u64().unwrap_or_default());
                    members.capture(key, || command_line(handle));
                    row["parent"] = parent(handle).into();
                    members.rows.push(row);
                }
                total += stats.WorkingSetSize as u64;
                found = true;
            }
        }
    }
    found.then_some(total)
}

// Called only for a verified member of the tool's job. No machine-wide scan.
fn process_info(handle: HANDLE, pid: usize, bytes: usize, cpus: u32) -> Option<serde_json::Value> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            SystemInformation::GetSystemTimeAsFileTime,
            Threading::{GetProcessTimes, QueryFullProcessImageNameW},
        },
    };
    let [mut start, mut exit, mut kernel, mut user, mut now] = [FILETIME::default(); 5];
    let mut image = [0u16; 1024];
    let mut len = image.len() as u32;
    // SAFETY: handle stays owned by working_set. All buffers are sized for the Win32 calls.
    unsafe {
        if GetProcessTimes(handle, &mut start, &mut exit, &mut kernel, &mut user) == 0 {
            return None;
        }
        GetSystemTimeAsFileTime(&mut now);
        if QueryFullProcessImageNameW(handle, 0, image.as_mut_ptr(), &mut len) == 0 {
            len = 0;
        }
    }
    let ticks = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | u64::from(t.dwLowDateTime);
    let elapsed = ticks(now).saturating_sub(ticks(start));
    let cpu = (100.0 * (ticks(kernel) + ticks(user)) as f64
        / elapsed.max(1) as f64
        / f64::from(cpus.max(1)))
    .clamp(0.0, 100.0);
    Some(serde_json::json!({
        "pid": pid,
        "created": ticks(start),
        "image": String::from_utf16_lossy(&image[..len as usize]),
        "duration_s": elapsed as f64 / 1e7,
        "cpu": cpu,
        "bytes": bytes,
        "running": true,
    }))
}

// Both queries operate on the same limited-rights handle already verified by
// IsProcessInJob. Never open a parent or read arbitrary process memory.
fn parent(handle: HANDLE) -> Option<usize> {
    use windows_sys::{
        Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation},
        Win32::System::Threading::PROCESS_BASIC_INFORMATION,
    };
    let mut info = PROCESS_BASIC_INFORMATION::default();
    // SAFETY: live job member and a correctly sized class-specific result.
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessBasicInformation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        )
    };
    (status >= 0).then_some(info.InheritedFromUniqueProcessId)
}

fn command_line(handle: HANDLE) -> Option<String> {
    use windows_sys::{
        Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
        Win32::Foundation::UNICODE_STRING,
    };
    // Pointer-aligned local buffer. Oversized or unavailable lines are omitted.
    let mut storage = vec![0usize; 16384 / size_of::<usize>()];
    let mut written = 0;
    let capacity = size_of_val(storage.as_slice());
    // SAFETY: live verified member. The output buffer is writable and aligned
    // for UNICODE_STRING; the class returns the text in this same buffer.
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessCommandLineInformation,
            storage.as_mut_ptr().cast(),
            capacity as u32,
            &mut written,
        )
    };
    if status < 0 || written as usize > capacity || (written as usize) < size_of::<UNICODE_STRING>()
    {
        return None;
    }
    // SAFETY: validate the returned offset against local storage before use;
    // never dereference the pointer supplied in the result.
    let header = unsafe { &*storage.as_ptr().cast::<UNICODE_STRING>() };
    let offset = (header.Buffer as usize).checked_sub(storage.as_ptr() as usize)?;
    let length = usize::from(header.Length);
    if offset < size_of::<UNICODE_STRING>()
        || offset % 2 != 0
        || length % 2 != 0
        || offset.checked_add(length)? > written as usize
    {
        return None;
    }
    // SAFETY: validated an aligned in-buffer UTF-16 range above.
    let text = unsafe {
        std::slice::from_raw_parts(storage.as_ptr().cast::<u16>().add(offset / 2), length / 2)
    };
    Some(String::from_utf16_lossy(text))
}
