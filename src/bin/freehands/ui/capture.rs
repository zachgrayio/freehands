//! Process output belongs to the host, not to any one chat or its transcript.
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    sync::LazyLock,
};
use tokio::sync::watch;

const LIMIT: usize = 32 * 1024;
static LOG: LazyLock<watch::Sender<VecDeque<u8>>> = LazyLock::new(watch::Sender::default);

pub(super) fn subscribe() -> watch::Receiver<VecDeque<u8>> {
    LOG.subscribe()
}

pub(crate) fn start() -> io::Result<impl Drop> {
    io::stdout().flush()?;
    let (mut reader, writer) = io::pipe()?;
    // Drain independently of the UI/runtime, even during blocking startup. Do
    // not wait for EOF at shutdown: a child can still hold a writer.
    std::thread::Builder::new()
        .name("ui-output".into())
        .spawn(move || {
            let mut chunk = [0; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => LOG.send_modify(|log| {
                        log.drain(..(log.len() + n).saturating_sub(LIMIT));
                        log.extend(&chunk[..n]);
                    }),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })?;
    platform::Redirect::install(writer)
}

#[cfg(unix)]
mod platform {
    use std::io::{self, Write};
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};

    pub struct Redirect(OwnedFd, OwnedFd);
    impl Redirect {
        pub(super) fn install(writer: io::PipeWriter) -> io::Result<Self> {
            let saved = Self(
                io::stdout().as_fd().try_clone_to_owned()?,
                io::stderr().as_fd().try_clone_to_owned()?,
            );
            for fd in [1, 2] {
                // SAFETY: dup2 retains its own reference to the pipe.
                if unsafe { libc::dup2(writer.as_raw_fd(), fd) } == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(saved)
        }
    }
    impl Drop for Redirect {
        fn drop(&mut self) {
            let _ = io::stdout().flush();
            // SAFETY: the saved descriptors are live until after restoration.
            unsafe {
                libc::dup2(self.0.as_raw_fd(), 1);
                libc::dup2(self.1.as_raw_fd(), 2);
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io::{self, Write};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE as ERR, STD_OUTPUT_HANDLE as OUT, SetStdHandle,
    };

    pub struct Redirect {
        stdout: usize,
        stderr: usize,
        writer: io::PipeWriter,
    }
    impl Redirect {
        pub(super) fn install(writer: io::PipeWriter) -> io::Result<Self> {
            // SAFETY: SetStdHandle borrows the handle. Keep the writer alive
            // and preserve even null handles (GUI launched without a console).
            unsafe {
                let saved = Self {
                    stdout: GetStdHandle(OUT) as usize,
                    stderr: GetStdHandle(ERR) as usize,
                    writer,
                };
                for stream in [OUT, ERR] {
                    if SetStdHandle(stream, saved.writer.as_raw_handle()) == 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(saved)
            }
        }
    }
    impl Drop for Redirect {
        fn drop(&mut self) {
            let _ = io::stdout().flush();
            // SAFETY: we never took ownership of the original handles.
            unsafe {
                SetStdHandle(OUT, self.stdout as _);
                SetStdHandle(ERR, self.stderr as _);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn redirects_both_streams_and_restores_them() -> io::Result<()> {
    // Never redirect the parent test harness or unrelated parallel tests.
    const CHILD: &str = "FREEHANDS_TEST_OUTPUT_REDIRECT";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "ui::capture::redirects_both_streams_and_restores_them",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()?;
        assert!(child.status.success(), "{child:?}");
        for stream in [child.stdout, child.stderr] {
            let text = String::from_utf8_lossy(&stream);
            assert!(
                text.contains("restored") && !text.contains("hidden"),
                "{text}"
            );
        }
        return Ok(());
    }
    let guard = start()?;
    io::stdout().write_all(&vec![b'x'; LIMIT + 1])?;
    println!("hidden out");
    eprintln!("hidden err");
    drop(guard);
    println!("restored");
    eprintln!("restored");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let bytes: Vec<_> = LOG.borrow().iter().copied().collect();
        if bytes.ends_with(b"hidden out\nhidden err\n") {
            assert_eq!(bytes.len(), LIMIT);
            return Ok(());
        }
        assert!(
            std::time::Instant::now() < deadline,
            "missing captured output"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
