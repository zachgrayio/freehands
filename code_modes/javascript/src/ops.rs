//! Synchronous host helpers. No JavaScript value is implicitly coerced to a
//! command or a path. In particular, don't serialize arbitrary objects to JSON.
use anyhow::{Context, Result, bail, ensure};
use freehands_code_mode::{Reply, Request, worker};
use std::{
    fs::{self, File},
    io::{self, Write},
    process::{Command, Stdio},
};
use v8::{FunctionCallbackArguments, Local, PinScope, Value};

const TEXT_LIMIT: usize = 16 * 1024 * 1024;
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
pub struct Io {
    pub out: File,
    pub env: Vec<(String, String)>,
    pub written: usize,
}

impl Write for Io {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > OUTPUT_LIMIT - self.written {
            return Err(io::Error::other("Cell output exceeds 4 MiB"));
        }
        let n = self.out.write(buf)?;
        self.written += n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn run(io: &Io, program: String, args: Vec<String>) -> Result<(i32, String, String)> {
    let mut child = Command::new(&program)
        .args(args)
        .envs(io.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Cannot run {program}"))?;
    let stdout = child.stdout.take().context("Missing stdout")?;
    let stderr = child.stderr.take().context("Missing stderr")?;
    let (stdout, stderr) = std::thread::scope(|s| {
        let err = s.spawn(move || worker::capture_pipe(stderr));
        let out = worker::capture_pipe(stdout);
        (
            out,
            err.join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("stderr reader failed"))),
        )
    });
    let status = child.wait()?;
    Ok((status.code().unwrap_or(-1), stdout?, stderr?))
}

fn text(scope: &PinScope, value: Local<Value>) -> Result<String> {
    let s = Local::<v8::String>::try_from(value).context("Expected a string")?;
    ensure!(s.utf8_length(scope) <= TEXT_LIMIT, "String exceeds 16 MiB");
    if s.is_onebyte() {
        return Ok(s.to_rust_string_lossy(scope));
    }
    // Never silently replace an unpaired JS surrogate in a file or argument.
    let mut units = vec![0; s.length()];
    s.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
    String::from_utf16(&units).context("Expected valid Unicode (unpaired surrogate)")
}
fn integer(value: Local<Value>) -> Result<u64> {
    let n = Local::<v8::Number>::try_from(value)
        .context("Expected a number")?
        .value();
    ensure!(
        n.fract() == 0. && (0.0..=9_007_199_254_740_991.).contains(&n),
        "Expected a non-negative safe integer"
    );
    Ok(n as u64)
}
fn string<'s>(scope: &PinScope<'s, '_>, text: &str) -> Result<Local<'s, Value>> {
    Ok(v8::String::new(scope, text)
        .context("String too large")?
        .into())
}
fn output<'s>(
    scope: &PinScope<'s, '_>,
    code: i32,
    fields: &[(&str, &str)],
) -> Result<Local<'s, Value>> {
    let object = v8::Object::new(scope);
    let put = |name: &str, value| -> Result<()> {
        let key = v8::String::new(scope, name).context("Missing output field")?;
        ensure!(
            object.create_data_property(scope, key.into(), value) == Some(true),
            "Cannot create output field"
        );
        Ok(())
    };
    put("code", v8::Integer::new(scope, code).into())?;
    for (name, value) in fields {
        put(name, string(scope, value)?)?;
    }
    Ok(object.into())
}

fn strings(scope: &mut PinScope, value: Local<Value>, bytes: &mut usize) -> Result<Vec<String>> {
    let argv = Local::<v8::Array>::try_from(value).context("Expected an array of strings")?;
    let len = argv.length();
    ensure!(len <= 16384, "Too many arguments");
    let mut values = Vec::new();
    for i in 0..len {
        let value = argv.get_index(scope, i).context("Missing argument")?;
        let arg = text(scope, value)?;
        // Count empty arguments too so arrays cannot bypass the budget.
        *bytes += arg.len() + size_of::<String>();
        ensure!(*bytes <= TEXT_LIMIT, "Arguments exceed 16 MiB");
        values.push(arg);
    }
    Ok(values)
}

fn invoke<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments,
) -> Result<Local<'s, Value>> {
    let op = text(scope, args.get(0))?;
    match op.as_str() {
        "print" => {
            let value = text(scope, args.get(1))?;
            let io = scope.get_slot_mut::<Io>().context("Outside a cell")?;
            writeln!(io, "{value}")?;
        }
        "read" => {
            let path = text(scope, args.get(1))?;
            let result = worker::read_text(&path)?;
            return string(scope, &result);
        }
        "write" => fs::write(text(scope, args.get(1))?, text(scope, args.get(2))?)?,
        "count_matches" | "replace_once" => {
            let source = text(scope, args.get(1))?;
            let pattern = text(scope, args.get(2))?;
            if op == "count_matches" {
                return Ok(v8::Number::new(
                    scope,
                    worker::count_matches(&source, &pattern)? as f64,
                )
                .into());
            }
            let replacement = text(scope, args.get(3))?;
            return string(
                scope,
                &worker::replace_once(&source, &pattern, &replacement)?,
            );
        }
        "read_lines" => {
            let path = text(scope, args.get(1))?;
            let start = integer(args.get(2))?.try_into()?;
            let count = integer(args.get(3))?.try_into()?;
            return string(scope, &worker::read_lines(&path, start, count)?);
        }
        "read_many" => {
            let paths = strings(scope, args.get(1), &mut 0)?;
            let io = scope.get_slot_mut::<Io>().context("Outside a cell")?;
            worker::read_many(&paths, io)?;
        }
        "parallel" | "parallel_capture" => {
            let list = Local::<v8::Array>::try_from(args.get(1))
                .context("Expected an array of commands")?;
            let n = list.length();
            // The shared scheduler runs waves of eight, just like Starlark.
            ensure!(n <= 16384, "Too many commands");
            let mut bytes = 0;
            let mut commands = Vec::new();
            for i in 0..n {
                let row = list.get_index(scope, i).context("Missing command")?;
                commands.push(strings(scope, row, &mut bytes)?);
            }
            let io = scope.get_slot_mut::<Io>().context("Outside a cell")?;
            if op == "parallel" {
                worker::parallel(commands, &io.env.clone(), io)?;
            } else {
                let results = worker::parallel_capture(commands, &io.env)?;
                let mut rows = Vec::new();
                for (code, combined) in results {
                    let fields = [
                        v8::Integer::new(scope, code).into(),
                        string(scope, &combined)?,
                    ];
                    rows.push(v8::Array::new_with_elements(scope, &fields).into());
                }
                return Ok(v8::Array::new_with_elements(scope, &rows).into());
            }
        }
        "run" | "spawn" => {
            let program = text(scope, args.get(1))?;
            let values = strings(scope, args.get(2), &mut program.len())?;
            let (program, values) = worker::resolve(&program, values)?;
            if op == "run" {
                let io = scope.get_slot::<Io>().context("Outside a cell")?;
                let (code, stdout, stderr) = run(io, program, values)?;
                return output(scope, code, &[("stdout", &stdout), ("stderr", &stderr)]);
            }
            let timeout_s = integer(args.get(3))?;
            let Reply::Spawned(id) = worker::job(Request::Spawn {
                program,
                args: values,
                timeout_s,
            })?
            else {
                bail!("Expected a job ID")
            };
            return Ok(v8::Number::new(scope, id as f64).into());
        }
        "poll" => {
            let Reply::Finished(done) = worker::job(Request::Poll {
                id: integer(args.get(1))?,
            })?
            else {
                bail!("Expected job status")
            };
            return Ok(v8::Boolean::new(scope, done).into());
        }
        "wait" => {
            let Reply::Collected {
                code,
                output: combined,
            } = worker::job(Request::Await {
                id: integer(args.get(1))?,
            })?
            else {
                bail!("Expected job output")
            };
            return output(scope, code, &[("output", &combined)]);
        }
        "cancel" => ensure!(
            matches!(
                worker::job(Request::Cancel {
                    id: integer(args.get(1))?
                })?,
                Reply::Cancelled
            ),
            "Expected cancellation"
        ),
        _ => bail!("Unknown helper"),
    }
    Ok(v8::undefined(scope).into())
}

pub fn native(scope: &mut PinScope, args: FunctionCallbackArguments, mut rv: v8::ReturnValue) {
    // Reading argument arrays may invoke a JS getter. Preserve the thrown
    // value (including its identity) rather than synthesizing a Rust error.
    let message = {
        v8::tc_scope!(let tc, scope);
        match invoke(tc, args) {
            Ok(value) => {
                rv.set(value);
                return;
            }
            Err(_) if tc.has_caught() => {
                tc.rethrow();
                return;
            }
            Err(err) => format!("{err:#}"),
        }
    };
    if let Some(msg) = v8::String::new(scope, &message[..message.floor_char_boundary(4096)]) {
        let e = v8::Exception::error(scope, msg);
        scope.throw_exception(e);
    }
}
