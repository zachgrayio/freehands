//! Persistent Starlark worker. This crate has no dependency on the Freehands host.
use anyhow::{Context, Result, bail};
use freehands_code_mode::{self as wire, Action, Binding, Capabilities, Host, Worker};
use starlark::{
    PrintHandler,
    any::ProvidesStaticType,
    environment::{FrozenModule, Globals, GlobalsBuilder, LibraryExtension, Module},
    eval::Evaluator,
    starlark_module,
    syntax::{AstModule, Dialect, ast::Stmt},
    values::{list::UnpackList, none::NoneType},
};
use std::{
    cell::Cell,
    fs::File,
    io::{self, Write},
    rc::Rc,
};

use wire::worker::{self, jobs};

#[derive(ProvidesStaticType)]
struct Environment {
    vars: Vec<(String, String)>,
    out: Output,
}

fn environment<'a>(eval: &'a Evaluator) -> Result<&'a Environment> {
    eval.extra
        .and_then(|v| v.downcast_ref::<Environment>())
        .context("Missing environment")
}

type Commands = UnpackList<UnpackList<String>>;
fn argv(commands: Commands) -> Vec<Vec<String>> {
    commands.items.into_iter().map(|cmd| cmd.items).collect()
}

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
        worker::count_matches(text, pattern)
    }
    fn replace_once(text: &str, pattern: &str, replacement: &str) -> anyhow::Result<String> {
        worker::replace_once(text, pattern, replacement)
    }

    fn read(path: &str) -> anyhow::Result<String> {
        worker::read_text(path)
    }
    fn read_lines(path: &str, start: i32, count: i32) -> anyhow::Result<String> {
        worker::read_lines(path, start, count)
    }
    fn read_many(paths: UnpackList<String>, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        worker::read_many(&paths.items, &environment(eval)?.out)?;
        Ok(NoneType)
    }
    fn parallel(commands: Commands, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        let env = environment(eval)?;
        worker::parallel(argv(commands), &env.vars, &env.out)?;
        Ok(NoneType)
    }
    fn parallel_capture(
        commands: Commands,
        eval: &mut Evaluator,
    ) -> anyhow::Result<Vec<(i32, String)>> {
        worker::parallel_capture(argv(commands), &environment(eval)?.vars)
    }
    fn write(path: &str, text: &str) -> anyhow::Result<NoneType> {
        anyhow::ensure!(text.len() <= worker::TEXT_LIMIT, "String exceeds 16 MiB");
        worker::write_text(path, text)?;
        Ok(NoneType)
    }
    fn run(
        program: &str,
        args: UnpackList<String>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<(i32, String, String)> {
        let env = environment(eval)?;
        worker::run(program, args.items, &env.vars)
    }
    fn spawn(
        program: &str,
        args: UnpackList<String>,
        #[starlark(default = 120)] timeout_s: i32,
    ) -> anyhow::Result<i64> {
        let id = jobs().spawn(program, args.items, timeout_s.try_into()?)?;
        Ok(id.try_into()?)
    }
    fn poll(id: i64) -> anyhow::Result<bool> {
        jobs().poll(id.try_into()?)
    }
    fn wait(id: i64) -> anyhow::Result<(i32, String)> {
        jobs().wait(id.try_into()?)
    }
    fn cancel(id: i64) -> anyhow::Result<NoneType> {
        jobs().cancel(id.try_into()?)?;
        Ok(NoneType)
    }
}

struct Output {
    file: File,
    remaining: Cell<usize>,
}

impl Output {
    fn new(file: File) -> Self {
        Self {
            file,
            remaining: Cell::new(worker::OUTPUT_LIMIT),
        }
    }
}

// All cell output shares one budget, including the last expression and batch helpers.
impl Write for &Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let left = self.remaining.get();
        if buf.len() > left {
            return Err(io::Error::other("Cell output exceeds 4 MiB"));
        }
        let n = (&self.file).write(buf)?;
        self.remaining.set(left - n);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&self.file).flush()
    }
}

impl PrintHandler for Output {
    fn println(mut self: &Self, text: &str) -> starlark::Result<()> {
        writeln!(self, "{text}").map_err(starlark::Error::new_other)
    }
}
struct Checkpoint {
    title: String,
    module: FrozenModule,
    names: Rc<[String]>,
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
                    let end = s.char_indices().nth(120).map_or(s.len(), |(i, _)| i);
                    format!("str = {:?}", &s[..end])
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

// Expressions can have external effects, but cannot bind module names.
// Treat every other statement conservatively, including conditional assignments.
fn expressions_only(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expression(_) => true,
        Stmt::Statements(items) => items.iter().all(|item| expressions_only(&item.node)),
        _ => false,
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
    ) -> Result<()> {
        let mut out = &env.out;
        match action {
            Action::Pop => {
                let cell = self.0.pop().context("Notebook is empty")?;
                writeln!(
                    out,
                    "Removed {}. Files and process effects are unchanged.",
                    cell.title
                )?;
            }
            Action::Stack => {
                for (i, cell) in self.0.iter().enumerate() {
                    writeln!(out, "#{} {}", i + 1, cell.title)?;
                }
                writeln!(out, "{} cells", self.0.len())?;
            }
            Action::Eval | Action::Inspect => {
                let ast = parse(code).map_err(|e| anyhow::anyhow!("{e}"))?;
                Module::with_temp_heap(|module| -> Result<()> {
                    let previous = self.0.last().filter(|_| action == Action::Eval);
                    if let Some(last) = previous {
                        for name in last.names.iter() {
                            let (v, _) = last.module.get_any_visibility(name)?;
                            module.set(name, module.frozen_heap().alloc(v).to_value());
                        }
                    }
                    let reuse = previous.filter(|_| expressions_only(&ast.statement().node));
                    {
                        let mut eval = Evaluator::new(&module);
                        eval.set_print_handler(out);
                        eval.extra = Some(env);
                        let result = eval.eval_module(ast, globals).map_err(runtime_error)?;
                        if !result.is_none() {
                            writeln!(out, "{}", result.to_repr())?;
                        }
                    }
                    if action == Action::Inspect {
                        return Ok(());
                    }
                    // Keep a separate stack entry, but share the immutable heap and names.
                    let (module, names) = if let Some(last) = reuse {
                        (last.module.clone(), Rc::clone(&last.names))
                    } else {
                        let mut names: Vec<String> = module
                            .names_and_visibilities()
                            .map(|(s, _)| s.as_str().to_owned())
                            .collect();
                        let module = module.freeze().map_err(|e| anyhow::anyhow!("{e:?}"))?;
                        // The compiler reserves slots for assignments in untaken
                        // branches. Do not publish or import an unbound slot.
                        names.retain(|name| module.get_any_visibility(name).is_ok());
                        (module, names.into())
                    };
                    self.0.push(Checkpoint {
                        title: title.chars().take(256).collect(),
                        module,
                        names,
                    });
                    Ok(())
                })?;
            }
        }
        Ok(())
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

fn globals() -> Globals {
    GlobalsBuilder::extended_by(&[
        LibraryExtension::Print,
        LibraryExtension::Json,
        LibraryExtension::StructType,
    ])
    .with(primitives)
    .build()
}

/// Serve the same framed protocol as any standalone executable plugin.
fn main() -> Result<()> {
    let globals = globals();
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
                ..
            } if ready => {
                let env = Environment {
                    out: Output::new(File::create(output.as_ref())?),
                    vars: env
                        .into_iter()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect(),
                };
                let mut out = &env.out;
                let status = match book.execute(
                    &globals,
                    action,
                    &description,
                    code.into_owned(),
                    &env,
                ) {
                    Ok(()) => 0,
                    Err(e) => {
                        let message = if action == Action::Eval {
                            "\nCell failed. New bindings were not saved; side effects may persist."
                        } else {
                            ""
                        };
                        // A full output file must not turn a cell error into a worker exit.
                        if writeln!(out, "{e:#}{message}").is_err() {
                            std::fs::write(output.as_ref(), "Cell output exceeds 4 MiB\n")?;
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
                    writes: freehands_code_mode::worker::take_writes(),
                    launches: worker::take_launches(),
                    table: None,
                    status,
                    depth: book.0.len(),
                    bindings,
                }
            }
            #[cfg(unix)]
            Host::Drain if ready => {
                worker::drain_helpers()?;
                Worker::Drained
            }
            _ => bail!("Unexpected host message"),
        };
        wire::send(io::stdout().lock(), &reply)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
