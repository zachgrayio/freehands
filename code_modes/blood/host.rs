//! The native Blood entry point owns the session. Rust owns the protocol,
//! output file and jobs. Neither side frees allocations made by the other.
use anyhow::{Context, Result, bail, ensure};
use freehands_code_mode::{self as wire, Binding, Capabilities, Host, VERSION, Worker, worker};
use std::{
    cell::RefCell,
    fs::File,
    io::{self, Write},
    slice, str,
};

const CAPS: Capabilities = Capabilities {
    persistent: true,
    inspect: true,
    bindings: true,
    managed_jobs: true,
    stack: false,
    pop: false,
    diagnostics: true,
};

// The VM can print repeatedly inside loops. Bound all such writes together
// and keep room to report a failed cell instead of burying it under output.
#[derive(Default)]
struct Printed(Vec<u8>);

impl Write for Printed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > worker::OUTPUT_LIMIT - self.0.len() {
            self.0.clear();
            return Err(io::Error::other("Cell output exceeds 4 MiB"));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Notebook {
    initialized: bool,
    check_only: bool,
    output: Option<File>,
    printed: Printed,
    env: Vec<(String, String)>,
    bindings: Vec<Binding>,
    buffer: Vec<u8>,
    failed: bool,
}

fn send(frame: Worker) -> Result<()> {
    wire::send(io::stdout().lock(), &frame)
}

fn command(s: &str) -> Result<Vec<String>> {
    let args: Vec<String> = if s.trim_start().starts_with('[') {
        serde_json::from_str(s).context(
            r#"Expected JSON argv like ["git","status"]; use shell(script) for shell syntax"#,
        )?
    } else {
        s.split_whitespace().map(String::from).collect()
    };
    ensure!(!args.is_empty(), "Expected a command");
    Ok(args)
}

fn commands(s: &str) -> Result<Vec<Vec<String>>> {
    serde_json::from_str(s).context(
        r#"Expected JSON argv lists like [["git","status"],["ls"]]; escape backslashes as \\ and newlines as \n"#,
    )
}

// Pass the complete script as one argument, never as interpolated JSON.
#[cfg(unix)]
fn shell(script: &str) -> Vec<String> {
    vec!["bash".into(), "-c".into(), script.into()]
}

#[cfg(windows)]
fn shell(script: &str) -> Vec<String> {
    [
        "powershell.exe",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ]
    .map(String::from)
    .into()
}

impl Notebook {
    fn next(&mut self) -> Result<usize> {
        let mut buf = Vec::new();
        loop {
            if !wire::receive(io::stdin().lock(), &mut buf)? {
                return Ok(0);
            }
            match serde_json::from_slice(&buf)? {
                Host::Prompt { protocol: VERSION } if !self.initialized => {
                    send(Worker::Prompt {
                        protocol: VERSION,
                        name: "blood".into(),
                        instructions: include_str!("prompt.txt").into(),
                        jobs: include_str!("jobs.txt").into(),
                    })?;
                    return Ok(0);
                }
                Host::Initialize {
                    protocol: VERSION,
                    check_only,
                } if !self.initialized => {
                    worker::use_local_rg()?;
                    self.initialized = true;
                    self.check_only = check_only;
                    send(Worker::Ready {
                        protocol: VERSION,
                        name: "blood".into(),
                        pid: None,
                        capabilities: CAPS,
                    })?;
                }
                #[cfg(unix)]
                Host::Drain if self.initialized && !self.check_only => {
                    worker::drain_helpers()?;
                    send(Worker::Drained)?;
                }
                Host::Check { code } if self.check_only => {
                    self.buffer = code.into_owned().into_bytes();
                    return Ok(self.buffer.len() + 1);
                }
                Host::Execute {
                    action,
                    code,
                    output,
                    env,
                    ..
                } if self.initialized && !self.check_only && CAPS.supports(action) => {
                    self.output = Some(File::create(output.as_ref())?);
                    self.env = env
                        .into_iter()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                    self.buffer = code.into_owned().into_bytes();
                    // Zero is EOF; an empty cell still requires a response.
                    return Ok(self.buffer.len() + 1);
                }
                _ => bail!("Unexpected Blood worker request"),
            }
        }
    }

    fn call(&mut self, op: &str, arg: &str) -> Result<String> {
        match op {
            "read" => worker::read_text(arg),
            "fh_read_lines" => {
                let (range, path) = arg.split_once('\0').context("Expected range and path")?;
                let (start, count) = range.split_once(':').context("Expected start:count")?;
                worker::read_lines(path, start.parse()?, count.parse()?)
            }
            "fh_quote" => Ok(serde_json::to_string(arg)?),
            "fh_read_many" | "fh_parallel" | "print" => {
                let out = &mut self.printed;
                match op {
                    "fh_read_many" => {
                        worker::read_many(&serde_json::from_str::<Vec<String>>(arg)?, out)?
                    }
                    "fh_parallel" => worker::parallel(commands(arg)?, &self.env, out)?,
                    _ => writeln!(out, "{arg}")?,
                }
                Ok(String::new())
            }
            "fh_capture" => {
                // The VM only accepts text callbacks. Length-prefix each output so
                // the prelude can retain arbitrary text (including NUL) without imports.
                use std::fmt::Write as _;
                let mut frames = String::new();
                for (code, output) in worker::parallel_capture(commands(arg)?, &self.env)? {
                    write!(frames, "{code}:{}:", output.len())?;
                    frames.push_str(&output);
                }
                Ok(frames)
            }
            "fh_field" => {
                ensure!(!arg.contains('\0'), "NUL in path or timeout");
                Ok(format!("{arg}\0"))
            }
            "fh_write" => {
                let (path, text) = arg.split_once('\0').context("Expected path and text")?;
                worker::write_text(path, text).with_context(|| format!("Writing {path}"))?;
                Ok(String::new())
            }
            "run" | "shell" => {
                let mut argv = if op == "shell" {
                    shell(arg)
                } else {
                    command(arg)?
                };
                let (status, out, err) = worker::run(&argv.remove(0), argv, &self.env)?;
                ensure!(status == 0, "exit {status}: {out}{err}");
                Ok(out)
            }
            "capture" => {
                let result = worker::parallel_capture(vec![command(arg)?], &self.env)?;
                Ok(serde_json::to_string(&result[0])?)
            }
            "parallel" => {
                let mut out = Vec::new();
                worker::parallel(commands(arg)?, &self.env, &mut out)?;
                Ok(String::from_utf8(out)?)
            }
            "parallel_capture" => Ok(serde_json::to_string(&worker::parallel_capture(
                commands(arg)?,
                &self.env,
            )?)?),
            "spawn" | "fh_spawn_for" => {
                let (timeout, cmd) = if op == "fh_spawn_for" {
                    let (seconds, cmd) = arg.split_once('\0').context("Missing job timeout")?;
                    (seconds.parse()?, cmd)
                } else {
                    (120, arg)
                };
                let mut argv = command(cmd)?;
                Ok(worker::jobs()
                    .spawn(&argv.remove(0), argv, timeout)?
                    .to_string())
            }
            "poll" => Ok(worker::jobs().poll(arg.parse()?)?.to_string()),
            "wait" | "await" => Ok(serde_json::to_string(&worker::jobs().wait(arg.parse()?)?)?),
            "cancel" => {
                worker::jobs().cancel(arg.parse()?)?;
                Ok(String::new())
            }
            _ => bail!("Unknown host operation: {op}"),
        }
    }

    fn finish(&mut self, status: i32, text: &str) -> Result<()> {
        let mut output = self.output.take().context("No active cell")?;
        output.write_all(&self.printed.0)?;
        self.printed.0.clear();
        if !text.is_empty() {
            output.write_all(text.as_bytes())?;
            if !text.ends_with('\n') {
                writeln!(output)?;
            }
        }
        output.flush()?;
        drop(output);
        self.env.clear();
        send(Worker::Completed {
            writes: freehands_code_mode::worker::take_writes(),
            status,
            launches: worker::take_launches(),
            depth: 0,
            bindings: std::mem::take(&mut self.bindings),
            table: None,
        })
    }
}

// Blood invokes all callbacks synchronously on its main thread. The scratch
// buffer stays owned by Rust until Blood copies it into an exact-size slice.
thread_local! { static STATE: RefCell<Notebook> = RefCell::default(); }

fn protocol<T>(result: Result<T>) -> T {
    result.unwrap_or_else(|error| {
        let _ = send(Worker::Error {
            message: format!("{error:#}"),
        });
        std::process::exit(1)
    })
}

unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    if len == 0 {
        return "";
    }
    // SAFETY: a Blood [u8] argument borrows these bytes until callback return.
    str::from_utf8(unsafe { slice::from_raw_parts(ptr, len) }).expect("Blood str is UTF-8")
}

// Rust supplies raw OS arguments even when the Blood static library has no
// process argv. A zero-length buffer selects the ordinary protocol worker.
#[unsafe(no_mangle)]
extern "C" fn fh_search_args() -> usize {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("rg")) {
        return 0;
    }
    STATE.with_borrow_mut(|s| {
        s.buffer.extend_from_slice(b"--no-require-git\0");
        for arg in args {
            s.buffer.extend_from_slice(arg.as_encoded_bytes());
            s.buffer.push(0);
        }
        s.buffer.len()
    })
}

#[unsafe(no_mangle)]
extern "C" fn fh_next() -> usize {
    protocol(STATE.with_borrow_mut(Notebook::next))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fh_copy(ptr: *mut u8, len: usize) {
    STATE.with_borrow_mut(|s| {
        assert_eq!(
            s.buffer.len(),
            len,
            "Blood requested a different buffer size"
        );
        // SAFETY: Bridge.copy provides an exclusive nonempty slice of this length.
        unsafe { slice::from_raw_parts_mut(ptr, len) }.copy_from_slice(&s.buffer);
        s.buffer = Vec::new();
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fh_call(op: *const u8, n: usize, arg: *const u8, m: usize) -> usize {
    // SAFETY: the native Bridge supplies both immutable slices for this call.
    let (op, arg) = unsafe { (text(op, n), text(arg, m)) };
    STATE.with_borrow_mut(|s| {
        let result = s.call(op, arg);
        s.failed = result.is_err();
        s.buffer = result
            .unwrap_or_else(|error| format!("{error:#}"))
            .into_bytes();
        s.buffer.len()
    })
}

#[unsafe(no_mangle)]
extern "C" fn fh_failed() -> u64 {
    STATE.with_borrow(|s| u64::from(s.failed))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fh_binding(name: *const u8, n: usize, ty: *const u8, m: usize) {
    // SAFETY: both slices are borrowed from Session.variables for this call.
    let (name, ty) = unsafe { (text(name, n), text(ty, m)) };
    STATE.with_borrow_mut(|s| {
        if s.bindings.len() < 512 && n <= 1024 && m <= 1024 {
            s.bindings.push(("Values".into(), name.into(), ty.into()));
        }
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fh_finish(status: u64, ptr: *const u8, len: usize) {
    // SAFETY: the result remains alive for the duration of Bridge.finish.
    let result = unsafe { text(ptr, len) };
    protocol(STATE.with_borrow_mut(|s| s.finish(status as i32, result)));
}

#[unsafe(no_mangle)]
extern "C" fn fh_library() -> usize {
    STATE.with_borrow_mut(|s| {
        s.buffer = include_bytes!("std.pack").to_vec();
        s.buffer.len()
    })
}

#[unsafe(no_mangle)]
extern "C" fn fh_check_only() -> u64 {
    STATE.with_borrow(|s| u64::from(s.check_only))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fh_checked(start: usize, end: usize, ptr: *const u8, len: usize) {
    // SAFETY: the native checker keeps the message alive for this call.
    let message = unsafe { text(ptr, len) };
    let errors = if message.is_empty() {
        vec![]
    } else {
        vec![wire::Diagnostic {
            start,
            end,
            message: message[..message.floor_char_boundary(4096)].into(),
        }]
    };
    protocol(send(Worker::Diagnostics { errors }));
}
