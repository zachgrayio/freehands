//! `freehands rg` is a one-shot tool: no agent, async runtime or extra process.
use std::{ffi::OsString, process::ExitCode};

#[cfg(all(embedded_bgrep, unix))]
pub(super) fn run(args: impl Iterator<Item = OsString>) -> anyhow::Result<ExitCode> {
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn bgrep_run(args: *const u8, len: usize) -> u8;
        fn blood_last_trap_code() -> i32;
    }

    let mut bytes = Vec::new();
    for arg in args {
        bytes.extend_from_slice(arg.as_bytes());
        bytes.push(0);
    }
    // SAFETY: bgrep borrows this NUL-delimited byte slice synchronously. A
    // trapped export returns zero; read its thread-local status immediately.
    let (status, trap) = unsafe {
        let status = bgrep_run(bytes.as_ptr(), bytes.len());
        (status, blood_last_trap_code())
    };
    if trap != 0 {
        eprintln!("bgrep: runtime trap {trap}");
        return Ok(2.into());
    }
    Ok(status.into())
}

#[cfg(all(embedded_bgrep, windows))]
pub(super) fn run(args: impl Iterator<Item = OsString>) -> anyhow::Result<ExitCode> {
    use std::ffi::{CString, c_char};

    // The Windows bootstrap archives Blood's executable objects with main
    // renamed. Pass our own WTF-8 argv, not the original UCRT command line.
    #[link(name = "legacy_stdio_definitions")]
    #[link(name = "synchronization")]
    unsafe extern "C" {
        fn bgrep_main(argc: i32, argv: *const *const c_char, envp: *const *const c_char) -> i32;
        fn _get_environ(env: *mut *const *const c_char) -> i32;
    }
    let mut words = vec![CString::new("rg")?];
    for arg in args {
        words.push(CString::new(arg.into_encoded_bytes())?);
    }
    let mut argv: Vec<_> = words.iter().map(|s| s.as_ptr()).collect();
    let argc = i32::try_from(argv.len())?;
    argv.push(std::ptr::null());
    let mut env = std::ptr::null();
    // SAFETY: UCRT supplies a borrowed envp. The terminated pointer array and
    // its strings stay live through main, before any agent threads start.
    let code = unsafe {
        anyhow::ensure!(
            _get_environ(&mut env) == 0,
            "cannot read process environment"
        );
        bgrep_main(argc, argv.as_ptr(), env)
    };
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(2)))
}

// Cargo-only and cross builds have no matching Blood bootstrap.
#[cfg(not(embedded_bgrep))]
pub(super) fn run(args: impl Iterator<Item = OsString>) -> anyhow::Result<ExitCode> {
    use anyhow::Context;
    let status = std::process::Command::new("rg")
        .args(args)
        .status()
        .context("This build does not embed bgrep; install rg on PATH")?;
    Ok(ExitCode::from(status.code().unwrap_or(2) as u8))
}
