//! One non-replaying worker per local runner. No interpreter state in the TUI.
use super::{Args, command, monitor, preview};
use anyhow::{Context, Result, ensure};
use process_wrap::tokio::ChildWrapper;
use std::{ffi::OsStr, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct Notebook(Mutex<State>);

#[derive(Default)]
struct State {
    worker: Option<Worker>,
    reset: bool,
}

struct Worker {
    child: Box<dyn ChildWrapper>,
    ready: bool,
    #[cfg(windows)]
    initial_members: u32,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl Worker {
    fn spawn(cwd: &Path, session: &Path) -> Result<Self> {
        let mut cmd = command(std::env::current_exe()?);
        cmd.command_mut()
            .arg("--internal-ocaml")
            .current_dir(cwd)
            .env("FREEHANDS_SESSION", session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        Ok(Self {
            child: cmd.spawn()?,
            ready: false,
            #[cfg(windows)]
            initial_members: 0,
        })
    }

    async fn submit(&mut self, request: &[u8]) -> Result<i32> {
        if !self.ready {
            let ready = self
                .child
                .stdout()
                .as_mut()
                .context("Missing notebook output")?
                .read_u8()
                .await?;
            ensure!(ready == 2, "Invalid notebook greeting");
            // CREATE_NO_WINDOW can also start a private console host in the
            // job. Measure membership before sending any model code.
            #[cfg(windows)]
            {
                self.initial_members = self.members()?;
            }
            self.ready = true;
        }
        let input = self
            .child
            .stdin()
            .as_mut()
            .context("Missing notebook input")?;
        input.write_all(request).await?;
        let status = self
            .child
            .stdout()
            .as_mut()
            .context("Missing notebook output")?
            .read_u8()
            .await?;
        ensure!(status <= 1, "Invalid notebook reply");
        // A surviving subprocess must not write beyond this reservation. Stop
        // the entire notebook rather than silently leaving a background writer.
        ensure!(self.alone().await?, "Notebook left a subprocess running");
        Ok(status.into())
    }

    #[cfg(windows)]
    async fn alone(&self) -> Result<bool> {
        Ok(self.members()? == self.initial_members)
    }

    #[cfg(windows)]
    fn members(&self) -> Result<u32> {
        use process_wrap::tokio::JobObjectChild;
        use std::{
            any::Any,
            os::windows::io::{AsHandle, AsRawHandle},
        };
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        let job = (&*self.child as &dyn Any)
            .downcast_ref::<JobObjectChild>()
            .context("No notebook job")?
            .job_handle();
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: live job and a sized output buffer for this information class.
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_handle().as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(info.ActiveProcesses)
    }

    #[cfg(unix)]
    async fn alone(&self) -> Result<bool> {
        let leader = self.child.id().context("Notebook exited")? as i32;
        Ok(tokio::task::spawn_blocking(move || super::writers::alone(leader)).await??)
    }
}

impl Notebook {
    pub(super) fn take_reset(&self) -> bool {
        // No call is in flight between tool batches. A worker can also die
        // while idle, before the agent has tried to submit another cell.
        let Ok(mut state) = self.0.try_lock() else {
            return false;
        };
        if let Some(worker) = &mut state.worker
            && let Ok(Some(_)) = worker.child.inner_mut().try_wait()
        {
            state.worker = None;
            state.reset = true;
        }
        std::mem::take(&mut state.reset)
    }

    pub(crate) async fn reset(&mut self) -> Result<()> {
        let state = self.0.get_mut();
        if let Some(mut worker) = state.worker.take() {
            state.reset = true;
            worker.child.start_kill()?;
            worker.child.wait().await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run(
        &self,
        monitor: Option<&monitor::Monitor>,
        args: &Args,
        cwd: &Path,
        session: &Path,
        path: &Path,
        cancel: &CancellationToken,
        env: &[(&str, &OsStr)],
    ) -> Result<(String, i32)> {
        let mut request = serde_json::to_vec(&serde_json::json!({
            "action": args.action, "description": args.description, "code": args.command,
            "output": path.to_str().context("Non-UTF8 notebook output path")?,
            "env": env.iter().map(|(key,value)| (*key, value.to_string_lossy())).collect::<Vec<_>>()
        }))?;
        request.push(b'\n');
        let mut slot = self.0.lock().await;
        ensure!(!cancel.is_cancelled(), "Interrupted");
        let fresh = slot.worker.is_none();
        // Taking ownership loses the worker on cancellation, including if
        // this future is dropped. Only a valid reply can put it back.
        let pending_reset = slot.reset;
        slot.reset = true;
        let mut worker = match slot.worker.take() {
            Some(worker) => {
                #[cfg(unix)]
                super::writers::reuse(worker.child.id().context("Notebook exited")?)?;
                worker
            }
            None => Worker::spawn(cwd, session)?,
        };
        let duration = Duration::from_secs(args.timeout_s.unwrap_or(120));
        let status = {
            let observe = monitor::observe(monitor, path, &args.command, &*worker.child, fresh);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(anyhow::anyhow!("Interrupted")),
                _ = tokio::time::sleep(duration) => Err(anyhow::anyhow!("Timeout")),
                result = worker.submit(&request) => result,
                never = observe => match never {},
            }
        };
        let (code, label) = match status {
            Ok(code) => {
                slot.worker = Some(worker);
                slot.reset = pending_reset;
                (code, if fresh { "new notebook" } else { "cell" }.to_owned())
            }
            Err(error) => {
                let _ = worker.child.start_kill();
                tokio::time::timeout(Duration::from_secs(5), worker.child.wait()).await??;
                (124, format!("{error}; notebook reset, effects may persist"))
            }
        };
        let text = match preview(path, 40_000).await {
            Err(_) if code == 124 => String::new(),
            result => result?,
        };
        Ok((format!("{text}\n[{label} {code}]"), code))
    }
}
