# Blood notebook

Build natively on Windows x64, Linux x64 or macOS arm64 (15+) with
`bazel build //:freehands`. Use `freehands --tool blood`,
select `/code blood`, or launch from source:

```powershell
bazel run //:freehands -- --tool blood
```

Blood is **not** in the default Auto list. To use it alongside other providers,
include `blood` in [auto_providers](../../docs/code-modes.md#auto-mode).

## Cells

Submit each line as a separate cell. A declaration can span multiple lines.
Strings have type `str`. Use `r#"..."#` for literal source text, including
newlines, quotes, backslashes and `$` without interpolation.

```blood
let numbers = [10u64, 20u64, 30u64]
fn double(x: u64) -> u64 { x * 2 }
let answer = double(numbers[1]) + 2
answer
```

The last cell displays `42`. Bindings, declarations and imports live in a resident
Blood REPL session. Failed cells do not replay or undo external effects. Each
inspection runs in a fresh worker. A timeout, cancellation or reset can discard
the live session. There is no Stack or Pop. The editor checks syntax, not types.

Import individual standard-library symbols before use:

```blood
:import std.text.split
:import std.Vec.push
:import std.text.join
let words = std.text.split("red blue", " ")
words.push("green")
std.text.join(words, ",")
```

The first import loads the embedded sources into a private, in-memory compiler
store. Allow several seconds once per worker. Ordinary cells and the helpers below
do not require that load. The worker does not load workspace packages or run
native FFI. The [fork's REPL](https://github.com/zachgrayio/blood/blob/a69a31be5a9ab6423b3dcbaa2f6f415926968ff1/docs/repl.md)
describes the supported language subset.

## Host helpers

These functions run inside guest control flow. They have the user's permissions;
inspection is a scheduling convention, not a sandbox.

- `read(path)` returns UTF-8 text. `write(path, text)` overwrites the file.
  Example: `write("notes.txt", replace_once(read("notes.txt"), "old", "new"))`.
  The pattern must match exactly once, including overlaps.
- `run("git status --short")` returns stdout or fails on nonzero exit.
  `capture(command)` returns JSON text `[exit_code, combined_output]`. There is no
  implicit shell. Simple commands split on whitespace. For exact arguments use
  a JSON array, e.g. `run(r#"["git","diff","--","my file.txt"]"#)`.
- `parallel(r#"[["git","status"],["git","diff"]]"#)` returns labeled output.
  `parallel_capture` takes the same JSON text and returns a JSON list of captures.
- In an unpeered live eval without edits, `let id = spawn("git status")` returns
  a string job ID. The default timeout is 120 seconds. Set a timeout with
  `spawn_for("git status", "30")`. `poll(id)` returns the string `"true"` or `"false"`.
  Collect with `wait(id)` or `await(id)` for JSON text, or stop with `cancel(id)`.
  The host stops outstanding jobs at turn end.

## Build and validation

[MODULE.bazel](../../MODULE.bazel) pins the fork source and each stage-0 compiler
by SHA-256. The bootstrap runs offline in disposable Bazel scratch space. Linux
and macOS use Blood's native static-library output with Bazel's LLVM compiler.
Blood uses LLVM's archiver on Linux and the Xcode toolchain's libtool on macOS.
Windows uses a link driver to archive COFF objects with pinned LLVM-MinGW.
Bazel links the archive and Rust protocol bridge into one worker.
Only the worker, manifest and notices ship; the standard library is embedded.
No Blood install, compiler CLI, project store or SDK is required at runtime.
Other platforms and cross builds omit the provider.

On Windows, use `//tests:protocol_windows` instead of `//tests:protocol`.

```sh
bazel test //tests:protocol --test_arg=blood --test_arg=inspector_parser
bazel build //:freehands
bazel run //tools/worker_bench:protocol -- --test blood
```
