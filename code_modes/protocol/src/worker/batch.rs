//! Foreground helpers. Output belongs to the cell, never to the protocol pipe.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    thread,
};

pub const TEXT_LIMIT: usize = 16 * 1024 * 1024;
pub const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

pub fn read_text(path: &str) -> Result<String> {
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(|| format!("Opening {path}"))?
        .take((TEXT_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= TEXT_LIMIT,
        "File exceeds 16 MiB; use read_lines"
    );
    decode(bytes)
}

// The byte limiter may split a valid UTF-8 sequence. Decode only after checking size.
fn decode(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).context("stream did not contain valid UTF-8")
}

pub fn capture_pipe(mut pipe: impl Read) -> Result<String> {
    let mut bytes = Vec::new();
    pipe.by_ref()
        .take((OUTPUT_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    // Even after overflow, drain until EOF so a writer cannot block the other
    // stream. Never silently pass a truncated result to a subsequent edit.
    if bytes.len() > OUTPUT_LIMIT {
        io::copy(&mut pipe, &mut io::sink())?;
        bail!("Command output exceeded 4 MiB per stream; filter output or redirect it to a file");
    }
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

pub fn read_lines(path: &str, start: i32, count: i32) -> Result<String> {
    ensure!(
        start >= 1 && count >= 0,
        "read_lines: start >= 1 and count >= 0"
    );
    let mut input = BufReader::new(File::open(path).with_context(|| format!("Opening {path}"))?);
    if count == 0 {
        return Ok(String::new());
    }
    // Count entire buffers at once; locate the exact boundary only in the last.
    let mut skip = (start - 1) as usize;
    while skip > 0 {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            return Ok(String::new());
        }
        let mut breaks = memchr::memchr_iter(b'\n', buf);
        let n = breaks.clone().count();
        if n >= skip {
            let end = breaks.nth(skip - 1).context("Missing counted line break")?;
            input.consume(end + 1);
            break;
        }
        skip -= n;
        let len = buf.len();
        input.consume(len);
    }
    let mut input = input.take((TEXT_LIMIT + 1) as u64);
    let mut bytes = Vec::new();
    for _ in 0..count {
        if input.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
    }
    ensure!(bytes.len() <= TEXT_LIMIT, "read_lines exceeds 16 MiB");
    let mut text = decode(bytes)?;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

pub fn read_many(paths: &[String], mut out: impl Write) -> Result<()> {
    let mut bytes = Vec::new();
    for path in paths {
        writeln!(out, "--- {path} ---")?;
        // Validate a complete file before writing any of its contents. Reuse
        // one allocation across files and never copy into an owned String.
        bytes.clear();
        let result = (|| -> Result<()> {
            File::open(path)
                .with_context(|| format!("Opening {path}"))?
                .take((TEXT_LIMIT + 1) as u64)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() <= TEXT_LIMIT,
                "File exceeds 16 MiB; use read_lines"
            );
            ensure!(
                simdutf8::basic::from_utf8(&bytes).is_ok(),
                "stream did not contain valid UTF-8"
            );
            Ok(())
        })();
        match result {
            Ok(()) => {
                out.write_all(&bytes)?;
                if !bytes.ends_with(b"\n") {
                    writeln!(out)?;
                }
            }
            Err(error) => writeln!(out, "{error}")?,
        }
    }
    Ok(())
}

type Env = [(String, String)];
type Captured = (i32, String);

pub fn run(program: &str, args: Vec<String>, env: &Env) -> Result<(i32, String, String)> {
    let (program, args) = super::resolve(program, args)?;
    let mut child = super::launch(
        Command::new(&program)
            .args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .with_context(|| format!("Cannot run {program}"))?;
    let stdout = child.stdout.take().context("Missing stdout")?;
    let stderr = child.stderr.take().context("Missing stderr")?;
    let (stdout, stderr) = std::thread::scope(|s| {
        let err = s.spawn(move || capture_pipe(stderr));
        let out = capture_pipe(stdout);
        (
            out,
            err.join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("stderr reader failed"))),
        )
    });
    let status = child.wait()?;
    Ok((status.code().unwrap_or(-1), stdout?, stderr?))
}

fn capture(argv: Vec<String>, env: &Env) -> Result<Captured> {
    let mut args = argv.into_iter();
    let program = args.next().context("parallel: empty command")?;
    let (program, args) = super::resolve(&program, args.collect())?;
    // Merge at the source to preserve interleaving. Drop both parent writers
    // before reading, then reap the child even if reading fails.
    let (reader, writer) = io::pipe()?;
    let mut child = match super::launch(
        Command::new(&program)
            .args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer),
    ) {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok((127, format!("{program}: command not found\n")));
        }
        Err(e) => return Err(e).with_context(|| format!("Starting {program}")),
    };
    let read = capture_pipe(reader);
    let status = child.wait()?;
    Ok((status.code().unwrap_or(-1), read?))
}

fn batches(
    commands: Vec<Vec<String>>,
    env: &Env,
    mut emit: impl FnMut(Captured) -> Result<()>,
) -> Result<()> {
    ensure!(
        commands.iter().all(|args| !args.is_empty()),
        "parallel: empty command"
    );
    let mut commands = commands.into_iter();
    while commands.len() != 0 {
        thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::new();
            for argv in commands.by_ref().take(8) {
                handles
                    .push(thread::Builder::new().spawn_scoped(scope, move || capture(argv, env))?);
            }
            for handle in handles {
                emit(
                    handle
                        .join()
                        .map_err(|_| anyhow::anyhow!("parallel worker panicked"))??,
                )?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

pub fn parallel_capture(commands: Vec<Vec<String>>, env: &Env) -> Result<Vec<Captured>> {
    let mut results = Vec::with_capacity(commands.len());
    let mut total = 0;
    batches(commands, env, |result| {
        total += result.1.len();
        ensure!(
            total <= TEXT_LIMIT,
            "parallel_capture exceeds 16 MiB combined output"
        );
        results.push(result);
        Ok(())
    })?;
    Ok(results)
}

pub fn parallel(commands: Vec<Vec<String>>, env: &Env, mut out: impl Write) -> Result<()> {
    let mut index = 0;
    batches(commands, env, |(code, text)| {
        index += 1;
        writeln!(out, "[{index}: exit {code}]")?;
        out.write_all(text.as_bytes())?;
        if !text.is_empty() && !text.ends_with('\n') {
            writeln!(out)?;
        }
        Ok(())
    })
}
