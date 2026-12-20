//! process-wrap creates the child suspended. Attach the outer observation
//! job in post_spawn, before its per-child kill-on-close job resumes it.
use super::{CommandWrap, Writers, io};
use process_wrap::tokio::CommandWrapper;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JobObjectBasicAccountingInformation, OpenJobObjectW, QueryInformationJobObject,
        },
        SystemServices::JOB_OBJECT_QUERY,
    },
};

fn name(value: String) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
// SeCreateGlobalPrivilege is required for global file mappings and symbolic
// links, not job objects. A Local fallback would hide writers from another login.
fn session(id: uuid::Uuid) -> Vec<u16> {
    name(format!(r"Global\Freehand-writers-{id}"))
}
fn command(id: u64) -> Vec<u16> {
    name(format!(r"Local\Freehand-command-{id:016x}"))
}

#[derive(Debug)]
pub(super) struct Group {
    // The outer job survives a last-owner crash even when the roster
    // disappears. It is shared across overlapping command teardown.
    session: OwnedHandle,
    command: OwnedHandle,
}
impl Group {
    pub(super) fn stop_abandoned(&self) {
        // SAFETY: this owned job only contains the abandoned command and
        // its notebook. The caller still verifies the session is empty.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(
                self.command.as_raw_handle(),
                1,
            );
        }
    }
    pub(super) fn create(serial: u64, id: uuid::Uuid) -> io::Result<Self> {
        fn open(name: Vec<u16>, exclusive: bool) -> io::Result<OwnedHandle> {
            // SAFETY: default non-inheritable handle, terminated name.
            unsafe {
                let handle = CreateJobObjectW(null(), name.as_ptr());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let exists = GetLastError() == ERROR_ALREADY_EXISTS;
                let job = OwnedHandle::from_raw_handle(handle);
                if exclusive && exists {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                Ok(job)
            }
        }
        Ok(Self {
            session: open(session(id), false)?,
            command: open(command(serial), true)?,
        })
    }
}

#[derive(Debug)]
struct Attach(Vec<Writers>);
impl CommandWrapper for Attach {
    fn post_spawn(
        &mut self,
        _: &mut tokio::process::Command,
        child: &mut tokio::process::Child,
        _: &CommandWrap,
    ) -> io::Result<()> {
        let process = child.raw_handle().ok_or(io::ErrorKind::BrokenPipe)?;
        for group in &self.0 {
            for job in [&group.group.session, &group.group.command] {
                // SAFETY: both handles remain owned and live during assignment.
                if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } == 0 {
                    let error = io::Error::last_os_error();
                    let _ = child.start_kill();
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}
pub(super) fn attach(cmd: &mut CommandWrap, groups: &[Writers]) {
    cmd.wrap(Attach(groups.to_vec()));
}

pub(super) fn quiet(serial: u64, id: uuid::Uuid) -> io::Result<bool> {
    // Persistent notebooks reuse their original command job. Always check
    // the session umbrella as well. Use a cross-login name here or a
    // different desktop could incorrectly certify a dead agent as quiet.
    Ok((serial == 0 || empty(command(serial))?) && empty(session(id))?)
}
fn empty(name: Vec<u16>) -> io::Result<bool> {
    // Windows retains the job until its last handle closes AND all members exit.
    // SAFETY: terminated input name, query-only handle, matching output layout.
    unsafe {
        let handle = OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr());
        if handle.is_null() {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                Ok(true)
            } else {
                Err(e)
            };
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        if QueryInformationJobObject(
            handle.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses == 0)
    }
}
pub(super) fn retire(_: u64) {}

#[test]
fn delayed_close_does_not_block_next_command() -> io::Result<()> {
    let sid = uuid::Uuid::new_v4();
    let first = Writers::new(sid)?;
    let second = Writers::new(sid)?;
    assert_ne!(first.id, second.id);
    assert!(quiet(second.id, sid)?);
    Ok(())
}

#[tokio::test]
async fn abandoned_notebook_grant_reaps_persistent_leader() -> anyhow::Result<()> {
    let sid = uuid::Uuid::new_v4();
    let job = Writers::new(sid)?;
    let grant = job.next_command();
    let mut child = super::track(vec![grant.clone()], async {
        let mut cmd = crate::shell::command("cmd.exe");
        cmd.command_mut()
            .args(["/D", "/Q", "/K"])
            .stdin(std::process::Stdio::piped());
        cmd.spawn()
    })
    .await?;
    let _input = child.stdin().take();
    assert!(!quiet(grant.id, sid)?);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !grant.settled(sid) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        child.wait().await
    })
    .await??;
    Ok(())
}
