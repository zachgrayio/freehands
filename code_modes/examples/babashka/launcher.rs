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

fn pump(mut from: impl Read, mut to: impl Write) {
    let mut buf = [0; 65536];
    while let Ok(n @ 1..) = from.read(&mut buf) {
        if to.write_all(&buf[..n]).and_then(|()| to.flush()).is_err() {
            break;
        }
    }
}

/// Wait for the one connection that presents the token. Ignore all others.
fn accept(listener: &TcpListener, token: &str, child: &mut Child) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + CONNECT;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut got = vec![0; token.len()];
                if stream.read_exact(&mut got).is_ok() && got == token.as_bytes() {
                    stream.set_read_timeout(None)?;
                    stream.set_nodelay(true)?;
                    return Ok(stream);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if child.try_wait()?.is_some() {
                    return Err(io::Error::other("Babashka exited before connecting"));
                }
                if Instant::now() > deadline {
                    return Err(io::Error::other("Babashka did not connect"));
                }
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
    // Closing stdin after this line lets a cell read end-of-file from it.
    let sent = match child.stdin.take() {
        Some(mut stdin) => writeln!(stdin, "{} {token}", listener.local_addr()?.port()),
        None => Err(io::Error::other("Babashka has no stdin")),
    };
    let stream = match sent.and_then(|()| accept(&listener, &token, &mut child)) {
        Ok(stream) => stream,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    drop(listener);
    let up = stream.try_clone()?;
    thread::spawn(move || {
        pump(io::stdin().lock(), &up);
        // The host closed its end. Babashka reads end-of-file and exits.
        let _ = up.shutdown(Shutdown::Write);
    });
    pump(&stream, io::stdout().lock());
    let code = child.wait()?.code().unwrap_or(1);
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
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
