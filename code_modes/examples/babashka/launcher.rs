//! Start Babashka with the protocol stream on a loopback socket.
//!
//! The host talks to a worker over its stdin and stdout. Babashka must not
//! own those pipes, or the programs a cell starts could inherit them. This
//! launcher keeps the pipes, starts `bb` with stdin closed and stdout
//! discarded, and copies frames to and from a socket that only `bb` can join.
//!
//! Usage: `bb-launcher <bb> <worker.clj>`
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const CONNECT: Duration = Duration::from_secs(10);

#[cfg(unix)]
fn random(buf: &mut [u8]) -> io::Result<()> {
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

#[cfg(windows)]
fn random(buf: &mut [u8]) -> io::Result<()> {
    #[link(name = "bcryptprimitives", kind = "raw-dylib")]
    unsafe extern "system" {
        fn ProcessPrng(data: *mut u8, len: usize) -> i32;
    }
    // SAFETY: the pointer and length describe `buf`, which is valid for writes.
    if unsafe { ProcessPrng(buf.as_mut_ptr(), buf.len()) } == 0 {
        return Err(io::Error::other("ProcessPrng failed"));
    }
    Ok(())
}

/// Any local process can connect to a loopback port. Only Babashka knows this.
fn token() -> io::Result<String> {
    let mut bytes = [0; 32];
    random(&mut bytes)?;
    let mut text = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    Ok(text)
}

fn pump(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut buf = [0; 65536];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n])?;
        to.flush()?;
    }
}

// A socket timeout applies per read. Partial reads must not extend the deadline.
fn authenticate(stream: &mut TcpStream, token: &str, deadline: Instant) -> io::Result<bool> {
    let until = deadline.min(Instant::now() + Duration::from_secs(2));
    let mut got = vec![0; token.len()];
    let mut remaining = got.as_mut_slice();
    while !remaining.is_empty() {
        let timeout = until.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Ok(false);
        }
        stream.set_read_timeout(Some(timeout))?;
        match stream.read(remaining) {
            Ok(0) | Err(_) => return Ok(false),
            Ok(n) => remaining = &mut remaining[n..],
        }
    }
    Ok(Instant::now() < until && got == token.as_bytes())
}

/// Wait for the one connection that presents the token. Ignore all others.
fn accept(listener: &TcpListener, token: &str, child: &mut Child) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + CONNECT;
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::other("Babashka did not connect"));
        }
        if child.try_wait()?.is_some() {
            return Err(io::Error::other("Babashka exited before connecting"));
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false)?;
                if authenticate(&mut stream, token, deadline)? {
                    stream.set_read_timeout(None)?;
                    stream.set_nodelay(true)?;
                    return Ok(stream);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_micros(200));
            }
            Err(e) => return Err(e),
        }
    }
}

fn run() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let (Some(bb), Some(worker), None) = (args.next(), args.next(), args.next()) else {
        return Err(io::Error::other("usage: bb-launcher <bb> <worker.clj>"));
    };
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let token = token()?;
    let mut child = Command::new(&bb)
        .arg(worker)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", bb.display())))?;
    let result = bridge(listener, &token, &mut child);
    if result.is_err() {
        // The host can close stdout while keeping stdin open. Do not wait for
        // an EOF that may never arrive, or leave bb running after a failure.
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    let code = status.code().unwrap_or(1);
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
}

fn bridge(listener: TcpListener, token: &str, child: &mut Child) -> io::Result<()> {
    // Closing stdin after this line lets a cell read end-of-file from it.
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Babashka has no stdin"))?;
    writeln!(stdin, "{} {token}", listener.local_addr()?.port())?;
    drop(stdin);
    let stream = accept(&listener, token, child)?;
    drop(listener);
    let up = stream.try_clone()?;
    thread::Builder::new().spawn(move || {
        let _ = pump(io::stdin().lock(), &up);
        let _ = up.shutdown(Shutdown::Write);
    })?;
    pump(&stream, io::stdout().lock())
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("bb-launcher: {e}");
            ExitCode::FAILURE
        }
    }
}
