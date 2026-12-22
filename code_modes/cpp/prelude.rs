//! The JIT borrows inputs only for this call. Return bytes through a synchronous
//! sink: allocations never cross the Rust/C++ runtime boundary.
use freehands_code_mode::worker;
use std::{
    ffi::c_void,
    io::{self, Write},
    slice, str,
};

// main.cpp owns the private protocol streams. Cell stdio is redirected to
// the output file, so it must never carry a job frame.
unsafe extern "C" {
    fn fh_job_read(ptr: *mut u8, size: usize) -> usize;
    fn fh_job_write(ptr: *const u8, size: usize) -> usize;
}

struct JobPipe;
impl io::Read for JobPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: only writes up to buf.len() bytes during this call.
        Ok(unsafe { fh_job_read(buf.as_mut_ptr(), buf.len()) })
    }
}
impl Write for JobPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: only reads the borrowed slice during this call.
        Ok(unsafe { fh_job_write(buf.as_ptr(), buf.len()) })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(()) // Unbuffered in main.cpp.
    }
}

#[repr(C)]
pub struct Text {
    bytes: *const u8,
    len: usize,
    command: usize,
}

// A failed transformation must not feed an empty result into a later write.
static FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn fh_take_error() -> bool {
    FAILED.swap(false, std::sync::atomic::Ordering::Relaxed)
}

#[cfg(unix)]
#[unsafe(no_mangle)]
pub extern "C" fn fh_drain() -> bool {
    worker::drain_helpers().is_ok()
}

type Sink = extern "C" fn(*mut c_void, i32, *const u8, usize);

/// # Safety
/// The caller supplies `len` readable descriptors with live, immutable bytes
/// and a non-throwing callback that consumes the result before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fh_call(
    op: u32,
    args: *const Text,
    len: usize,
    start: i32,
    count: i32,
    ctx: *mut c_void,
    sink: Sink,
) -> bool {
    let emit = |code, s: &str| sink(ctx, code, s.as_ptr(), s.len());
    let run = || -> Result<(), String> {
        if op == 8 {
            emit(0, if fh_take_error() { "1" } else { "0" });
            return Ok(());
        }
        if FAILED.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("skipped after a previous helper failure".into());
        }
        if len > 65536 || (len != 0 && (args.is_null() || !args.is_aligned())) {
            return Err("invalid argument array".into());
        }
        let items = if len == 0 {
            &[]
        } else {
            // SAFETY: descriptor array is borrowed for this call (see contract).
            unsafe { slice::from_raw_parts(args, len) }
        };
        let text = |v: &Text| -> Result<&str, String> {
            if v.len == 0 {
                return Ok("");
            }
            if v.bytes.is_null() || v.len > isize::MAX as usize {
                return Err("invalid string".into());
            }
            // SAFETY: no data outlives the call, including scoped command threads.
            str::from_utf8(unsafe { slice::from_raw_parts(v.bytes, v.len) })
                .map_err(|e| format!("{e:#}"))
        };
        let arg = |i| {
            items
                .get(i)
                .ok_or("missing argument".to_owned())
                .and_then(text)
        };
        let error = |e: std::io::Error| e.to_string();
        match op {
            0 => emit(
                0,
                &worker::read_text(arg(0)?).map_err(|e| format!("{e:#}"))?,
            ),
            1 => {
                let value = arg(1)?;
                if value.len() > 16 * 1024 * 1024 {
                    return Err("write exceeds 16 MiB".into());
                }
                std::fs::write(arg(0)?, value).map_err(error)?;
            }
            2 => emit(
                0,
                &worker::read_lines(arg(0)?, start, count).map_err(|e| format!("{e:#}"))?,
            ),
            3 => emit(
                0,
                &worker::count_matches(arg(0)?, arg(1)?)
                    .map_err(|e| format!("{e:#}"))?
                    .to_string(),
            ),
            4 => emit(
                0,
                &worker::replace_once(arg(0)?, arg(1)?, arg(2)?).map_err(|e| format!("{e:#}"))?,
            ),
            5 => {
                let paths = items
                    .iter()
                    .map(|v| text(v).map(str::to_owned))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut out = std::io::stdout().lock();
                worker::read_many(&paths, &mut out).map_err(|e| format!("{e:#}"))?;
                out.flush().map_err(error)?;
            }
            6 | 7 => {
                if !(0..=8).contains(&count) {
                    return Err("expected at most eight commands".into());
                }
                let mut commands = vec![Vec::new(); count as usize];
                for v in items {
                    commands
                        .get_mut(v.command)
                        .ok_or("invalid command index")?
                        .push(text(v)?.to_owned());
                }
                if op == 6 {
                    let mut out = std::io::stdout().lock();
                    worker::parallel(commands, &[], &mut out).map_err(|e| format!("{e:#}"))?;
                    out.flush().map_err(error)?;
                } else {
                    for (code, output) in
                        worker::parallel_capture(commands, &[]).map_err(|e| format!("{e:#}"))?
                    {
                        emit(code, &output);
                    }
                }
            }
            9..=12 => {
                let id = || arg(0)?.parse::<u64>().map_err(|e| e.to_string());
                let mut jobs = worker::JobClient::new(JobPipe, JobPipe);
                match op {
                    9 => {
                        let (program, args) = items.split_first().ok_or("empty command")?;
                        let args = args
                            .iter()
                            .map(|v| text(v).map(str::to_owned))
                            .collect::<Result<_, _>>()?;
                        let timeout = start.try_into().map_err(|_| "Invalid job timeout")?;
                        jobs.spawn(text(program)?, args, timeout)
                            .map(|id| emit(0, &id.to_string()))
                    }
                    10 => jobs
                        .poll(id()?)
                        .map(|done| emit(0, if done { "1" } else { "0" })),
                    11 => jobs.wait(id()?).map(|(code, output)| emit(code, &output)),
                    _ => jobs.cancel(id()?),
                }
                .map_err(|e| e.to_string())?;
            }
            _ => return Err("unknown operation".into()),
        }
        Ok(())
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "never unwind through the JIT C ABI"
    )]
    match std::panic::catch_unwind(run) {
        Ok(Ok(())) => return true,
        Ok(Err(e)) => emit(-1, &e),
        Err(_) => emit(-1, "worker helper panicked"),
    }
    FAILED.store(true, std::sync::atomic::Ordering::Relaxed);
    false
}
