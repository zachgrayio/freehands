//! process-wrap creates the child suspended. Attach the outer observation
//! job in post_spawn, before its per-child kill-on-close job resumes it.
use super::{CommandWrap, Writers, io};
use process_wrap::tokio::CommandWrapper;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::Arc,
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

fn name(id: uuid::Uuid) -> Vec<u16> {
    format!("Global\\Freehand-writers-{id}\0")
        .encode_utf16()
        .collect()
}

#[derive(Debug)]
pub(super) struct Group(OwnedHandle);
impl Group {
    pub(super) fn create(_: u64, id: uuid::Uuid) -> io::Result<Self> {
        let name = name(id);
        // SAFETY: default non-inheritable handle, terminated name. Take ownership once.
        unsafe {
            let handle = CreateJobObjectW(null(), name.as_ptr());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(handle);
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Ok(Self(job))
        }
    }
}

#[derive(Debug)]
struct Attach(Vec<Arc<Group>>);
impl CommandWrapper for Attach {
    fn post_spawn(
        &mut self,
        _: &mut tokio::process::Command,
        child: &mut tokio::process::Child,
        _: &CommandWrap,
    ) -> io::Result<()> {
        let process = child.raw_handle().ok_or(io::ErrorKind::BrokenPipe)?;
        for group in &self.0 {
            // SAFETY: both handles remain owned and live during assignment.
            if unsafe { AssignProcessToJobObject(group.0.as_raw_handle(), process) } == 0 {
                let error = io::Error::last_os_error();
                let _ = child.start_kill();
                return Err(error);
            }
        }
        Ok(())
    }
}
pub(super) fn attach(cmd: &mut CommandWrap, groups: &[Writers]) {
    cmd.wrap(Attach(groups.iter().map(|g| g.group.clone()).collect()));
}

pub(super) fn quiet(_: u64, id: uuid::Uuid) -> io::Result<bool> {
    // Windows retains the job until its last handle closes AND all members exit.
    // SAFETY: terminated input name, query-only handle, matching output layout.
    unsafe {
        let handle = OpenJobObjectW(JOB_OBJECT_QUERY, 0, name(id).as_ptr());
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
