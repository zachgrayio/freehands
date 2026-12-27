# Blood notebook

Build natively on Windows x64, Linux x64 or macOS arm64 (15+) with
`bazel build //:freehands`. Use `freehands --tool blood`,
select `/code blood`, or launch from source:

```powershell
bazel run //:freehands -- --tool blood
```

Blood is bundled and included in [Auto mode](../../docs/code-modes.md#auto-mode) by default on Windows x64, Linux x64 and macOS arm64.

## Cells

Run this example as one cell. Separate statements with newlines or semicolons.
Strings have type `str`. Use `r#"..."#` for literal source text, including
newlines, quotes, backslashes and `$` without interpolation. Use `r##"..."##`
when the text contains `"#`. Ordinary strings interpolate `str`, `bool` and
`u64` without imports: `let n = 42; "answer: $n"`.

```blood
let numbers = [10u64, 20u64, 30u64]
fn double(x: u64) -> u64 { x * 2 }
let answer = double(numbers[1]) + 2
answer
```

The last result is `42`. Top-level bindings and declarations persist together
when the cell succeeds. Use `{ ... }` for temporary locals. A failed cell leaves
notebook state unchanged but does not undo file writes or commands. Each
inspection runs in a fresh worker. A timeout, cancellation or reset can discard
the live session. There is no Stack or Pop. The editor checks syntax, not types.

Submit each `:import` in its own cell, then run the remaining lines together:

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
native FFI. The [fork's REPL](https://github.com/zachgrayio/blood/blob/e9c1c685e9a2967e90fb9f40c461a9683ce9b0d8/docs/repl.md)
describes the supported language subset.

## Host helpers

These functions run inside guest control flow. They have the user's permissions;
inspection is a scheduling convention, not a sandbox.

- `read(path)` returns UTF-8 text. `write(path, text)` overwrites the file.
  Example: `write("notes.txt", replace_once(read("notes.txt"), "old", "new"))`.
  The pattern must match exactly once, including overlaps.
- `count_matches(text, pattern)` returns a `u64` count of non-overlapping literal
  matches. Both it and `replace_once` reject empty patterns. They run in
  [native Blood](../../docs/native-blood.md), as do the protocol and other helpers.
- `run("git status --short")` returns stdout or fails on nonzero exit.
  `capture(command)` returns JSON text `[exit_code, combined_output]`. There is no
  implicit shell. Simple commands split on whitespace. For exact arguments use
  a JSON array, e.g. `run(r#"["git","diff","--","my file.txt"]"#)`.
- An installed `rg` wins. If missing, Blood command helpers use bgrep built into
  `freehands_blood`. The shared `freehands rg` command uses the host’s engine (ripgrep in the Rust host, bgrep in Blood).
- `shell(script)` passes a complete script to Bash on Unix or PowerShell on
  Windows without JSON encoding. Like `run`, it returns stdout or fails on a
  nonzero exit. Use it for shell syntax, not for untrusted arguments.
- `parallel(r#"[["git","status"],["git","diff"]]"#)` returns labeled output.
  `parallel_capture` takes the same JSON text and returns a JSON list of captures.
- In an unpeered live eval without edits, `let id = spawn("git status")` returns
  a string job ID. The default timeout is 120 seconds. Set a timeout with
  `spawn_for("git status", "30")`. `poll(id)` returns the string `"true"` or `"false"`.
  Collect with `wait(id)` or `await(id)` for JSON text, or stop with `cancel(id)`.
  The host stops outstanding jobs at turn end.

## Build and validation

[MODULE.bazel](../../MODULE.bazel) pins the fork source and each stage-0 compiler
by SHA-256. The [native build driver](../../blood/driver/worker.blood) stages the same
compiler as the Blood host in a disposable offline workspace. It embeds the
ordinary std sources (not tests or the checkout) as a compressed constant.
The first import inflates them on the in-memory disk. The worker implements
the v1 wire format in Blood and runs the REPL and bgrep in one executable.
Only the worker, manifest and notices ship; the standard library is embedded.
No Blood install, compiler CLI, project store or SDK is required at runtime.
Other platforms and cross builds omit the provider.

On Windows, use `//tests:protocol_windows` instead of `//tests:protocol`.

```sh
bazel test //tests:protocol --test_arg=blood --test_arg=inspector_parser
bazel build //:freehands
bazel run //tools/worker_bench:protocol -- --test blood
```
