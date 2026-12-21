//! Persistent Starlark worker. This crate has no dependency on the Freehands host.
use anyhow::{Context, Result, bail, ensure};
use freehands_code_mode::{
    self as wire, Action, Binding, Capabilities, Host, Reply, Request, Worker,
};
use starlark::{
    PrintHandler,
    any::ProvidesStaticType,
    environment::{FrozenModule, Globals, GlobalsBuilder, LibraryExtension, Module},
    eval::Evaluator,
    starlark_module,
    syntax::{AstModule, Dialect},
    values::{list::UnpackList, none::NoneType},
};
use std::{
    fs::File,
    io::{self, Write},
    process::Command,
};

// Resolve both foreground commands and host-owned jobs the same way. Bash
// must check its own PATH after startup files, not the worker's PATH.
fn resolve(program: &str, mut args: Vec<String>) -> Result<(String, Vec<String>)> {
    if program == "rg" && which::which(program).is_err() {
        args.insert(0, "rg".into());
        return Ok((
            std::env::var("FREEHANDS_EXE").context("Missing Freehands path")?,
            args,
        ));
    }
    if let [flag, script, ..] = args.as_mut_slice()
        && matches!(flag.as_str(), "-c" | "-lc" | "-cl")
        && std::path::Path::new(program).file_name().is_some_and(|s| {
            s == "bash"
                || cfg!(windows)
                    && (s.eq_ignore_ascii_case("bash.exe") || s.eq_ignore_ascii_case("bash"))
        })
    {
        script.insert_str(0, include_str!("../../protocol/rg.bash"));
    }
    Ok((program.into(), args))
}

fn job(request: Request) -> Result<Reply> {
    wire::send(io::stdout().lock(), &Worker::Job { request })?;
    let mut buf = Vec::new();
    ensure!(wire::receive(io::stdin().lock(), &mut buf)?, "Host closed");
    match serde_json::from_slice(&buf)? {
        Host::JobResult {
            result: Reply::Error { error },
        } => bail!("{error}"),
        Host::JobResult { result } => Ok(result),
        _ => bail!("Expected job result"),
    }
}

#[derive(ProvidesStaticType)]
struct Environment(Vec<(String, String)>);

// Include call sites without echoing potentially large or sensitive source
// lines (particularly literal replacement arguments). Leave print output alone.
fn runtime_error(error: starlark::Error) -> anyhow::Error {
    use std::fmt::Write as _;
    let mut message = error.without_diagnostic().to_string();
    if let Some(span) = error.span() {
        let _ = write!(message, "\n  at {span}");
    }
    for frame in error.call_stack().frames.iter().rev() {
        if frame.location.is_some() && frame.location.as_ref() != error.span() {
            let _ = write!(message, "\n  {frame}");
        }
    }
    anyhow::Error::msg(message)
}

#[starlark_module]
fn primitives(builder: &mut GlobalsBuilder) {
    fn count_matches(text: &str, pattern: &str) -> anyhow::Result<i64> {
        ensure!(!pattern.is_empty(), "count_matches: empty pattern");
        Ok(text.matches(pattern).count() as i64)
    }
    fn replace_once(text: &str, pattern: &str, replacement: &str) -> anyhow::Result<String> {
        ensure!(!pattern.is_empty(), "replace_once: empty pattern");
        let preview = || {
            let short = &pattern[..pattern.floor_char_boundary(80)];
            let suffix = if short.len() < pattern.len() {
                "..."
            } else {
                ""
            };
            format!("{short:?}{suffix}")
        };
        let Some(first) = text.find(pattern) else {
            bail!("replace_once: no match for {}", preview());
        };
        // Restart one character after the first start, not after the match.
        let next = text.ceil_char_boundary(first + 1);
        if let Some(delta) = text[next..].find(pattern) {
            let position = |offset| {
                let prefix = &text[..offset];
                let line = prefix.matches('\n').count() + 1;
                let byte = offset + 1 - prefix.rfind('\n').map_or(0, |i| i + 1);
                format!("{line}:{byte}")
            };
            bail!(
                "replace_once: multiple matches (first two at {} and {}, line:byte) for {}",
                position(first),
                position(next + delta),
                preview()
            );
        }
        let mut edited = String::with_capacity(text.len() - pattern.len() + replacement.len());
        edited.push_str(&text[..first]);
        edited.push_str(replacement);
        edited.push_str(&text[first + pattern.len()..]);
        Ok(edited)
    }
    fn read(path: &str) -> anyhow::Result<String> {
        let text = std::fs::read_to_string(path)?;
        Ok(text)
    }
    fn write(path: &str, text: &str) -> anyhow::Result<NoneType> {
        std::fs::write(path, text)?;
        Ok(NoneType)
    }
    fn run(
        program: &str,
        args: UnpackList<String>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<(i32, String, String)> {
        let env = eval
            .extra
            .and_then(|v| v.downcast_ref::<Environment>())
            .context("Missing environment")?;
        let (program, args) = resolve(program, args.items)?;
        let out = Command::new(program)
            .args(args)
            .envs(env.0.iter().map(|(k, v)| (k, v)))
            .output()?;
        let text = |bytes| {
            String::from_utf8(bytes)
                .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
        };
        Ok((
            out.status.code().unwrap_or(-1),
            text(out.stdout),
            text(out.stderr),
        ))
    }
    fn spawn(
        program: &str,
        args: UnpackList<String>,
        #[starlark(default = 120)] timeout_s: i32,
    ) -> anyhow::Result<i64> {
        let (program, args) = resolve(program, args.items)?;
        let Reply::Spawned(id) = job(Request::Spawn {
            program,
            args,
            timeout_s: timeout_s.try_into()?,
        })?
        else {
            bail!("Expected job ID")
        };
        Ok(id.try_into()?)
    }
    fn poll(id: i64) -> anyhow::Result<bool> {
        let Reply::Finished(done) = job(Request::Poll { id: id.try_into()? })? else {
            bail!("Expected job status")
        };
        Ok(done)
    }
    fn wait(id: i64) -> anyhow::Result<(i32, String)> {
        let Reply::Collected { code, output } = job(Request::Await { id: id.try_into()? })? else {
            bail!("Expected job output")
        };
        Ok((code, output))
    }
    fn cancel(id: i64) -> anyhow::Result<NoneType> {
        ensure!(
            matches!(
                job(Request::Cancel { id: id.try_into()? })?,
                Reply::Cancelled
            ),
            "Expected cancellation"
        );
        Ok(NoneType)
    }
}

struct Output(File);
impl PrintHandler for Output {
    fn println(&self, text: &str) -> starlark::Result<()> {
        writeln!(&self.0, "{text}").map_err(starlark::Error::new_other)
    }
}
struct Checkpoint {
    title: String,
    module: FrozenModule,
    names: Vec<String>,
}
impl Checkpoint {
    fn snapshot(&self) -> Result<Vec<Binding>> {
        self.names
            .iter()
            .take(512)
            .map(|name| {
                let (owned, _) = self.module.get_any_visibility(name)?;
                let v = owned.value();
                let ty = v.get_type();
                let category = if ty == "function" {
                    "Functions"
                } else {
                    "Values"
                };
                let info = if let Some(s) = v.unpack_str() {
                    format!("str = {:?}", s.chars().take(120).collect::<String>())
                } else if v.unpack_i32().is_some() || v.unpack_bool().is_some() {
                    format!("{ty} = {v}")
                } else {
                    ty.into()
                };
                Ok((category.into(), name.chars().take(160).collect(), info))
            })
            .collect()
    }
}

#[derive(Default)]
struct Notebook(Vec<Checkpoint>);
impl Notebook {
    fn execute(
        &mut self,
        globals: &Globals,
        action: Action,
        title: &str,
        code: String,
        env: &Environment,
        out: &Output,
    ) -> Result<()> {
        match action {
            Action::Pop => {
                let cell = self.0.pop().context("Notebook is empty")?;
                writeln!(
                    &out.0,
                    "Removed {}. Files and process effects are unchanged.",
                    cell.title
                )?;
            }
            Action::Stack => {
                for (i, cell) in self.0.iter().enumerate() {
                    writeln!(&out.0, "#{} {}", i + 1, cell.title)?;
                }
                writeln!(&out.0, "{} cells", self.0.len())?;
            }
            Action::Eval | Action::Inspect => {
                let ast = parse(code).map_err(|e| anyhow::anyhow!("{e}"))?;
                Module::with_temp_heap(|module| -> Result<()> {
                    if action == Action::Eval
                        && let Some(last) = self.0.last()
                    {
                        for name in &last.names {
                            let (v, _) = last.module.get_any_visibility(name)?;
                            module.set(name, module.frozen_heap().alloc(v).to_value());
                        }
                    }
                    {
                        let mut eval = Evaluator::new(&module);
                        eval.set_print_handler(out);
                        eval.extra = Some(env);
                        let result = eval.eval_module(ast, globals).map_err(runtime_error)?;
                        if !result.is_none() {
                            writeln!(&out.0, "{}", result.to_repr())?;
                        }
                    }
                    // Commit only after evaluation and freezing both succeeded.
                    if action == Action::Eval {
                        let mut names: Vec<String> = module
                            .names_and_visibilities()
                            .map(|(s, _)| s.as_str().to_owned())
                            .collect();
                        let module = module.freeze().map_err(|e| anyhow::anyhow!("{e:?}"))?;
                        // The compiler reserves slots for assignments in untaken
                        // branches. Do not publish or import an unbound slot.
                        names.retain(|name| module.get_any_visibility(name).is_ok());
                        self.0.push(Checkpoint {
                            title: title.chars().take(256).collect(),
                            module,
                            names,
                        });
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}

// Only the single-threaded worker may reap its adopted descendants. The host
// verifies the census again and tears down the worker on any failure.
#[cfg(unix)]
fn drain_helpers() -> Result<()> {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    // SAFETY: this disposable interpreter is idle between cells. Signal only
    // our own private session's group, never the parent or another session.
    unsafe {
        let pid = libc::getpid();
        ensure!(
            pid > 1 && libc::getsid(0) == pid && libc::getpgrp() == pid,
            "Worker is not isolated"
        );
        let prev = libc::signal(libc::SIGTERM, libc::SIG_IGN);
        ensure!(prev != libc::SIG_ERR, "Cannot protect interpreter");
        let sent = libc::kill(-pid, libc::SIGTERM);
        let restored = libc::signal(libc::SIGTERM, prev);
        ensure!(
            sent == 0 && restored != libc::SIG_ERR,
            "Cannot drain helper processes"
        );
    }
    let until = Instant::now() + Duration::from_millis(250);
    loop {
        // SAFETY: no command is in flight. No status is requested or read.
        let child = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if child < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ECHILD) {
                return Ok(());
            }
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e.into());
            }
        }
        ensure!(Instant::now() < until, "Worker helper did not exit");
        if child == 0 {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn parse(code: String) -> starlark::Result<AstModule> {
    AstModule::parse(
        "cell.star",
        code,
        &Dialect {
            enable_top_level_stmt: true,
            ..Dialect::Standard
        },
    )
}

/// Serve the same framed protocol as any standalone executable plugin.
fn main() -> Result<()> {
    let globals = GlobalsBuilder::extended_by(&[
        LibraryExtension::Print,
        LibraryExtension::Json,
        LibraryExtension::StructType,
    ])
    .with(primitives)
    .build();
    let mut book = Notebook::default();
    let mut buf = Vec::new();
    let mut ready = false;
    while wire::receive(io::stdin().lock(), &mut buf)? {
        let reply = match serde_json::from_slice(&buf)? {
            Host::Prompt {
                protocol: wire::VERSION,
            } if !ready => {
                return wire::send(
                    io::stdout().lock(),
                    &Worker::Prompt {
                        protocol: wire::VERSION,
                        name: "starlark".into(),
                        instructions: include_str!("../prompt.txt").into(),
                        jobs: include_str!("../jobs.txt").into(),
                    },
                );
            }
            Host::Initialize {
                protocol: wire::VERSION,
                ..
            } if !ready => {
                ready = true;
                Worker::Ready {
                    pid: None,
                    name: "starlark".into(),
                    protocol: wire::VERSION,
                    capabilities: Capabilities::FULL,
                }
            }
            Host::Check { code } if ready => {
                let errors = parse(code.into_owned())
                    .err()
                    .into_iter()
                    .map(|e| {
                        let (start, end) = e.span().map_or((0, 0), |s| {
                            (s.span.begin().get() as usize, s.span.end().get() as usize)
                        });
                        wire::Diagnostic {
                            start,
                            end,
                            message: e.without_diagnostic().to_string(),
                        }
                    })
                    .collect();
                Worker::Diagnostics { errors }
            }
            Host::Execute {
                action,
                description,
                code,
                output,
                env,
            } if ready => {
                let out = Output(File::create(output.as_ref())?);
                let env = Environment(
                    env.into_iter()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect(),
                );
                let status = match book.execute(
                    &globals,
                    action,
                    &description,
                    code.into_owned(),
                    &env,
                    &out,
                ) {
                    Ok(()) => 0,
                    Err(e) => {
                        writeln!(&out.0, "{e:#}")?;
                        if action == Action::Eval {
                            writeln!(
                                &out.0,
                                "Cell failed. New bindings were not saved; side effects may persist."
                            )?;
                        }
                        1
                    }
                };
                let bindings = book
                    .0
                    .last()
                    .map(Checkpoint::snapshot)
                    .transpose()?
                    .unwrap_or_default();
                Worker::Completed {
                    status,
                    depth: book.0.len(),
                    bindings,
                }
            }
            #[cfg(unix)]
            Host::Drain if ready => {
                drain_helpers()?;
                Worker::Drained
            }
            _ => bail!("Unexpected host message"),
        };
        wire::send(io::stdout().lock(), &reply)?;
    }
    Ok(())
}
