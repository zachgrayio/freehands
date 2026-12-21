//! Foreground helpers. Output belongs to the cell, never to the protocol pipe.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    thread,
};

const TEXT_LIMIT: usize = 16 * 1024 * 1024;
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

pub fn read_text(path: &str) -> Result<String> {
    let mut text = String::new();
    File::open(path)
        .with_context(|| format!("Opening {path}"))?
        .take((TEXT_LIMIT + 1) as u64)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() <= TEXT_LIMIT,
        "File exceeds 16 MiB; use read_lines"
    );
    Ok(text)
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
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn read_lines(path: &str, start: i32, count: i32) -> Result<String> {
    ensure!(
        start >= 1 && count >= 0,
        "read_lines: start >= 1 and count >= 0"
    );
    let mut input = BufReader::new(File::open(path).with_context(|| format!("Opening {path}"))?);
    for _ in 1..start {
        if count == 0 || input.skip_until(b'\n')? == 0 {
            return Ok(String::new());
        }
    }
    let mut input = input.take((TEXT_LIMIT + 1) as u64);
    let mut text = String::new();
    for _ in 0..count {
        if input.read_line(&mut text)? == 0 {
            break;
        }
    }
    ensure!(text.len() <= TEXT_LIMIT, "read_lines exceeds 16 MiB");
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

pub fn read_many(paths: &[String], mut out: impl Write) -> Result<()> {
    for path in paths {
        writeln!(out, "--- {path} ---")?;
        match read_text(path) {
            Ok(text) => {
                out.write_all(text.as_bytes())?;
                if !text.ends_with('\n') {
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

fn capture(argv: Vec<String>, env: &Env) -> Result<Captured> {
    let mut args = argv.into_iter();
    let program = args.next().context("parallel: empty command")?;
    let (program, args) = super::resolve(&program, args.collect())?;
    // Merge at the source to preserve interleaving. Drop both parent writers
    // before reading, then reap the child even if reading fails.
    let (reader, writer) = io::pipe()?;
    let mut child = match Command::new(&program)
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn()
    {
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
