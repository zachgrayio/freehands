//! CPython owns evaluation. Only Rust reads or writes v1 frames, including
//! synchronous job exchanges nested inside an evaluation.
use anyhow::{Result, bail, ensure};
use freehands_code_mode::{
    self as wire, Action, Binding, Capabilities, Diagnostic, Host, VERSION, Worker, worker,
};
use pyo3::prelude::*;
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(windows)]
use std::os::windows::io::AsHandle;
use std::{cell::Cell, fs::File, io};

#[pyclass(unsendable)]
struct Channel {
    input: File,
    output: File,
    evaluating: Cell<bool>,
}

impl Channel {
    fn jobs(&self) -> Result<worker::JobClient<&File, &File>> {
        ensure!(
            self.evaluating.get(),
            "Managed jobs require a live evaluation"
        );
        Ok(worker::JobClient::new(&self.input, &self.output))
    }
}

#[pymethods]
impl Channel {
    // Duplicate the control pipes before Python redirects the standard handles.
    #[new]
    fn new() -> io::Result<Self> {
        #[cfg(unix)]
        let (input, output) = (
            io::stdin().as_fd().try_clone_to_owned()?,
            io::stdout().as_fd().try_clone_to_owned()?,
        );
        #[cfg(windows)]
        let (input, output) = (
            io::stdin().as_handle().try_clone_to_owned()?,
            io::stdout().as_handle().try_clone_to_owned()?,
        );
        Ok(Self {
            input: input.into(),
            output: output.into(),
            evaluating: Cell::new(false),
        })
    }

    fn serve(
        &self,
        py: Python<'_>,
        check: &Bound<'_, PyAny>,
        execute: &Bound<'_, PyAny>,
    ) -> Result<()> {
        let mut buf = Vec::new();
        let mut checking = None;
        let input = &self.input;
        while py.detach(|| wire::receive(input, &mut buf))? {
            let reply = match serde_json::from_slice(&buf)? {
                Host::Prompt { protocol: VERSION } if checking.is_none() => {
                    return wire::send(
                        &self.output,
                        &Worker::Prompt {
                            protocol: VERSION,
                            name: "python".into(),
                            instructions: include_str!("prompt.txt").into(),
                            jobs: include_str!("jobs.txt").into(),
                        },
                    );
                }
                Host::Initialize {
                    protocol: VERSION,
                    check_only,
                } if checking.is_none() => {
                    checking = Some(check_only);
                    Worker::Ready {
                        protocol: VERSION,
                        name: "python".into(),
                        // A Windows venv can start us through a redirector.
                        pid: Some(std::process::id()),
                        capabilities: Capabilities::FULL,
                    }
                }
                Host::Check { code } if checking.is_some() => {
                    let error: Option<(usize, usize, String)> =
                        check.call1((code.as_ref(),))?.extract()?;
                    Worker::Diagnostics {
                        errors: error
                            .into_iter()
                            .map(|(start, end, message)| Diagnostic {
                                start,
                                end,
                                message,
                            })
                            .collect(),
                    }
                }
                #[cfg(unix)]
                Host::Drain if checking == Some(false) => {
                    worker::drain_helpers()?;
                    Worker::Drained
                }
                Host::Execute {
                    action,
                    code,
                    description,
                    output,
                    env,
                    table_path,
                } if checking == Some(false) => {
                    let name = match action {
                        Action::Eval => "eval",
                        Action::Inspect => "inspect",
                        Action::Stack => "stack",
                        Action::Pop => "pop",
                    };
                    self.evaluating.set(action == Action::Eval);
                    let result = execute.call1((
                        name,
                        code.as_ref(),
                        description.as_ref(),
                        output.as_ref(),
                        env,
                        table_path.as_deref(),
                    ));
                    self.evaluating.set(false);
                    let (status, depth, bindings, table): (
                        i32,
                        usize,
                        Vec<Binding>,
                        Option<String>,
                    ) = result?.extract()?;
                    Worker::Completed {
                        writes: freehands_code_mode::worker::take_writes(),
                        status,
                        depth,
                        bindings,
                        table: table.as_deref().map(serde_json::from_str).transpose()?,
                        launches: worker::take_launches(),
                    }
                }
                _ => bail!("Unexpected Python worker request"),
            };
            wire::send(&self.output, &reply)?;
        }
        Ok(())
    }

    #[pyo3(signature = (program, args, timeout_s=120))]
    fn spawn(&self, program: &str, args: Vec<String>, timeout_s: u64) -> Result<u64> {
        self.jobs()?.spawn(program, args, timeout_s)
    }
    fn poll(&self, id: u64) -> Result<bool> {
        self.jobs()?.poll(id)
    }
    fn wait(&self, py: Python<'_>, id: u64) -> Result<(i32, String)> {
        let mut jobs = self.jobs()?;
        py.detach(|| jobs.wait(id))
    }
    fn cancel(&self, id: u64) -> Result<()> {
        self.jobs()?.cancel(id)
    }
}

#[pymodule]
mod _freehands {
    #[pymodule_export]
    use super::Channel;
    use super::{Python, Result, ensure, io, worker};
    use pyo3::{PyErr, PyResult, exceptions::PyOSError, pyfunction};

    // Keep validation errors intact. For OS failures let CPython select the
    // OSError subclass, including its Win32-to-errno mapping on Windows.
    fn file_error(path: &str, error: anyhow::Error) -> PyErr {
        let Some(source) = error.downcast_ref::<io::Error>() else {
            return error.into();
        };
        let Some(code) = source.raw_os_error() else {
            return PyOSError::new_err(format!("{path}: {source}"));
        };
        #[cfg(windows)]
        let args = (0, source.to_string(), path.to_owned(), code);
        #[cfg(not(windows))]
        let args = (code, source.to_string(), path.to_owned());
        PyOSError::new_err(args)
    }

    #[pyfunction]
    fn read(py: Python<'_>, path: &str) -> PyResult<String> {
        py.detach(|| worker::read_text(path))
            .map_err(|error| file_error(path, error))
    }
    #[pyfunction]
    fn write(py: Python<'_>, path: &str, text: &str) -> PyResult<()> {
        py.detach(|| -> Result<()> {
            ensure!(text.len() <= worker::TEXT_LIMIT, "write exceeds 16 MiB");
            Ok(worker::write_text(path, text)?)
        })
        .map_err(|error| file_error(path, error))
    }
    #[pyfunction(signature = (path, start=1, count=30))]
    fn read_lines(py: Python<'_>, path: &str, start: i32, count: i32) -> PyResult<String> {
        py.detach(|| worker::read_lines(path, start, count))
            .map_err(|error| file_error(path, error))
    }
    #[pyfunction]
    fn read_many(py: Python<'_>, paths: Vec<String>) -> Result<()> {
        py.detach(|| worker::read_many(&paths, io::stdout().lock()))
    }
    #[pyfunction]
    fn count_matches(text: &str, pattern: &str) -> Result<i64> {
        worker::count_matches(text, pattern)
    }
    #[pyfunction]
    fn replace_once(text: &str, pattern: &str, replacement: &str) -> Result<String> {
        worker::replace_once(text, pattern, replacement)
    }
    #[pyfunction]
    fn run(
        py: Python<'_>,
        program: &str,
        args: Vec<String>,
        env: Vec<(String, String)>,
    ) -> Result<(i32, String, String)> {
        py.detach(|| worker::run(program, args, &env))
    }
    #[pyfunction]
    fn parallel(
        py: Python<'_>,
        commands: Vec<Vec<String>>,
        env: Vec<(String, String)>,
    ) -> Result<()> {
        py.detach(|| worker::parallel(commands, &env, io::stdout().lock()))
    }
    #[pyfunction]
    fn parallel_capture(
        py: Python<'_>,
        commands: Vec<Vec<String>>,
        env: Vec<(String, String)>,
    ) -> Result<Vec<(i32, String)>> {
        py.detach(|| worker::parallel_capture(commands, &env))
    }
}
