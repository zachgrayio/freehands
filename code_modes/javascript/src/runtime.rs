use crate::{
    cell::{self, Cell},
    history::{History, Layer},
    ops,
    promises::{self, Promises},
};
use anyhow::{Context, Result, bail};
use freehands_code_mode::{Action, Binding, Diagnostic};
use std::{
    fmt::Write as _,
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};
use v8::{Function, Global, Local, PinScope, Value};

const HEAP_LIMIT: usize = 256 * 1024 * 1024;
struct HeapGuard {
    handle: v8::IsolateHandle,
    exceeded: AtomicBool,
}

extern "C" fn near_limit(data: *mut std::ffi::c_void, current: usize, _: usize) -> usize {
    // SAFETY: the boxed guard below stays at a stable address until after the
    // isolate is dropped. This callback never enters JS or touches the pipes.
    let guard = unsafe { &*data.cast::<HeapGuard>() };
    if guard.exceeded.swap(true, Ordering::Relaxed) {
        std::process::exit(1);
    }
    guard.handle.terminate_execution();
    // Let V8 unwind instead of trying to keep running at the heap limit.
    current + 32 * 1024 * 1024
}

pub struct Notebook {
    history: History,
    root: Global<Function>,
    print: Global<Function>,
    context: Global<v8::Context>,
    // Drop all global handles before the isolate and the guard last.
    isolate: v8::OwnedIsolate,
    guard: Box<HeapGuard>,
    pub discard: bool,
}

fn bootstrap<'s>(scope: &mut PinScope<'s, '_>, code: &str) -> Result<Local<'s, Function>> {
    let text = v8::String::new(scope, code).context("JavaScript bootstrap too large")?;
    let value = v8::Script::compile(scope, text, None)
        .and_then(|s| s.run(scope))
        .context("Invalid JavaScript bootstrap")?;
    Ok(Local::<Function>::try_from(value)?)
}

pub fn exception(scope: &mut PinScope, value: Local<Value>) -> String {
    // Read V8's captured frames instead of invoking a user-defined .stack getter.
    let message = v8::Exception::create_message(scope, value)
        .get(scope)
        .to_rust_string_lossy(scope);
    let mut text: String = message.chars().take(4096).collect();
    if let Some(trace) = v8::Exception::get_stack_trace(scope, value) {
        for i in 0..trace.get_frame_count().min(16) {
            let Some(frame) = trace.get_frame(scope, i) else {
                continue;
            };
            let Some(name) = frame.get_script_name_or_source_url(scope) else {
                continue;
            };
            let name = name.to_rust_string_lossy(scope);
            if let Some(place) = cell::location(&name, frame.get_line_number(), frame.get_column())
            {
                let _ = write!(text, "\n  at {place}");
            }
        }
    }
    text
}

fn new_isolate() -> v8::OwnedIsolate {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        v8::V8::initialize_platform(v8::new_default_platform(1, false).make_shared());
        v8::V8::initialize();
    });
    v8::Isolate::new(
        crate::buffers::params()
            .heap_limits(0, HEAP_LIMIT)
            .allow_atomics_wait(false),
    )
}

// Drafts need V8's parser (e.g. duplicate declarations), not a live
// environment, helper functions, or code execution.
pub fn draft(code: &str) -> Result<Cell, Diagnostic> {
    let cell = cell::parse(code, 1)?;
    let mut isolate = new_isolate();
    v8::scope!(let scope, &mut isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    validate(scope, code, cell)
}
fn validate(scope: &mut PinScope, code: &str, cell: Cell) -> Result<Cell, Diagnostic> {
    v8::tc_scope!(let scope, scope);
    let source = v8::String::new(scope, &cell.source).ok_or_else(|| Diagnostic {
        start: 0,
        end: 0,
        message: "Cell too large".into(),
    })?;
    if v8::Script::compile(scope, source, None).is_none() {
        let Some(msg) = scope.message() else {
            return Err(Diagnostic {
                start: 0,
                end: 0,
                message: "Cannot compile cell".into(),
            });
        };
        return Err(Diagnostic {
            start: cell.offset(code, msg.get_start_position()),
            end: cell.offset(code, msg.get_end_position()),
            message: msg
                .get(scope)
                .to_rust_string_lossy(scope)
                .chars()
                .take(1024)
                .collect(),
        });
    }
    Ok(cell)
}

impl Notebook {
    pub fn new() -> Result<Self> {
        let mut isolate = new_isolate();
        let guard = Box::new(HeapGuard {
            handle: isolate.thread_safe_handle(),
            exceeded: AtomicBool::new(false),
        });
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 16);
        let (context, root, print) = {
            v8::scope!(let scope, &mut isolate);
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let hook =
                Function::new(scope, promises::init).context("Cannot create promise hook")?;
            scope.set_promise_hooks(Some(hook), None, None, None);
            let init = bootstrap(scope, include_str!("prelude.js"))?;
            let native =
                Function::new(scope, ops::native).context("Cannot create native helpers")?;
            let recv = v8::undefined(scope);
            let print = init
                .call(scope, recv.into(), &[native.into()])
                .context("Cannot install helpers")?;
            let root = bootstrap(scope, &format!("\"use strict\"; ({})", cell::EVALUATOR))?;
            (
                Global::new(scope, context),
                Global::new(scope, root),
                Global::new(scope, Local::<Function>::try_from(print)?),
            )
        };
        isolate.add_near_heap_limit_callback(
            near_limit,
            std::ptr::from_ref(&*guard).cast_mut().cast(),
        );
        Ok(Self {
            history: History::default(),
            root,
            print,
            context,
            isolate,
            guard,
            discard: false,
        })
    }
    pub fn bindings(&mut self) -> Result<Vec<Binding>> {
        v8::scope!(let scope, &mut self.isolate);
        let context = Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        self.history.bindings(scope)
    }
    pub fn depth(&self) -> usize {
        self.history.0.len()
    }
    pub fn check(&mut self, code: &str) -> Result<Cell, Diagnostic> {
        let cell = cell::parse(code, self.depth() + 1)?;
        v8::scope!(let scope, &mut self.isolate);
        let context = Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        validate(scope, code, cell)
    }
    pub fn execute(&mut self, action: Action, code: &str, title: &str, io: ops::Io) -> Result<()> {
        match action {
            Action::Stack => {
                for (i, layer) in self.history.0.iter().enumerate() {
                    writeln!(&io.out, "#{} {}", i + 1, layer.title)?;
                }
                writeln!(&io.out, "{} cells", self.depth())?;
            }
            Action::Pop => {
                v8::scope!(let scope, &mut self.isolate);
                let context = Local::new(scope, &self.context);
                let scope = &mut v8::ContextScope::new(scope, context);
                let removed = self.history.pop(scope)?;
                writeln!(
                    &io.out,
                    "Removed {removed}. Object mutations and external effects are unchanged."
                )?;
            }
            Action::Eval | Action::Inspect => {
                let cell = self.check(code).map_err(|e| {
                    let prefix = code.get(..e.start).unwrap_or_default();
                    let line = prefix.matches('\n').count() + 1;
                    anyhow::anyhow!(
                        "SyntaxError at cell-{}.js:{line} (byte {}): {}",
                        self.depth() + 1,
                        e.start,
                        e.message
                    )
                })?;
                self.history.check_limits(&cell.names)?;
                self.isolate.set_slot(io);
                self.isolate.set_slot(Promises::default());
                let result = self.evaluate(cell, title, action == Action::Inspect);
                // Also remove the tracker if evaluation exited before settlement.
                self.isolate.remove_slot::<Promises>();
                self.isolate.remove_slot::<ops::Io>();
                if self.guard.exceeded.load(Ordering::Relaxed) {
                    self.discard = true;
                    bail!("JavaScript heap limit exceeded");
                }
                result?;
            }
        }
        Ok(())
    }
    fn evaluate(&mut self, cell: Cell, title: &str, inspect: bool) -> Result<()> {
        v8::scope!(let scope, &mut self.isolate);
        let context = Local::new(scope, &self.context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let previous = if inspect {
            &self.root
        } else {
            self.history.evaluator().unwrap_or(&self.root)
        };
        let eval = Local::new(scope, previous);
        let print = Local::new(scope, &self.print);
        let before = self.history.before(scope)?;
        let result = run(scope, cell, title, eval, print);
        if self.guard.exceeded.load(Ordering::Relaxed) {
            bail!("Heap exhausted")
        }
        scope.perform_microtask_checkpoint();
        if self.guard.exceeded.load(Ordering::Relaxed) {
            bail!("Heap exhausted");
        }
        let promises = scope
            .remove_slot::<Promises>()
            .context("Missing promise tracker")?;
        let settled = promises.check(scope, &mut self.discard);
        if self.discard {
            return settled;
        }
        let result = result.and_then(|layer| settled.map(|()| layer));
        if inspect {
            return result.map(drop);
        }
        self.history.finish(scope, before, result)
    }
}

fn run(
    scope: &mut PinScope,
    cell: Cell,
    title: &str,
    eval: Local<Function>,
    print: Local<Function>,
) -> Result<Layer> {
    v8::tc_scope!(let scope, scope);
    let source = v8::String::new(scope, &cell.source).context("Source too large")?;
    let recv = v8::undefined(scope).into();
    let Some(value) = eval.call(scope, recv, &[source.into()]) else {
        let err = scope.exception().context("Cell execution failed")?;
        bail!("{}", exception(scope, err));
    };
    let promise = Local::<v8::Promise>::try_from(value)?;
    scope.perform_microtask_checkpoint();
    match promise.state() {
        v8::PromiseState::Pending => bail!("Unresolved promise"),
        v8::PromiseState::Rejected => {
            let error = promise.result(scope);
            bail!("{}", exception(scope, error));
        }
        v8::PromiseState::Fulfilled => {}
    }
    let results = Local::<v8::Array>::try_from(promise.result(scope))?;
    let result = results.get_index(scope, 0).context("Missing result")?;
    if !result.is_undefined() && print.call(scope, recv, &[result]).is_none() {
        let error = scope.exception().context("Cannot display result")?;
        bail!("{}", exception(scope, error));
    }
    Layer::capture(scope, title, cell.names, results)
}
