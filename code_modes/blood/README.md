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
Strings have type `str`. Ordinary strings interpolate `str`, `bool` and `u64`
without imports: `let n = 42; "answer: $n"`. Default to raw strings for command arguments,
regexes and source text. `r"\bMap\b"` preserves backslashes and `$`. Use ordinary
strings only when you want interpolation or escape processing.
Use `r#"..."#` when the text contains double quotes and `r##"..."##` when it
contains `"#`. For literal searches, prefer `rg -F`.

```blood
let numbers = [10u64, 20u64, 30u64]
fn double(x: u64) -> u64 { x * 2 }
let answer = double(numbers[1]) + 2
answer
```

The last result is `42`. Use `print(text)` to display intermediate strings. Top-level bindings and declarations persist together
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
native FFI. The [fork's REPL](https://github.com/zachgrayio/blood/blob/e0c94ebfd7fcc82690bed354ce370fa3d154cda5/docs/repl.md)
describes the supported language subset.

## Host helpers

These functions run inside guest control flow. They have the user's permissions;
inspection is a scheduling convention, not a sandbox.

The built-in prelude takes Blood arrays of literal strings. No imports, shell
quoting or JSON encoding are needed. Use `.clone()` when putting a saved string in
an array so the notebook retains the original binding.

```blood
let file = r"README.md"
read_many([file.clone(), r"Cargo.toml"])
fh.parallel([[r"rg", r"-n", r"\bMap\b", r"src"], [r"rg", r"-nF", r"code mode", file.clone()]])
```

Save results to work with them in later cells:

```blood
let checks = fh.parallel_capture([[r"git", r"diff", r"--check"], [r"git", r"diff", r"--stat"]])
if checks[0].code == 0 { checks[1].output } else { checks[0].output }
```

- `read_many(paths)` prints labeled files in order, including per-file errors.
  `read_lines(path, 20, 30)` returns up to 30 lines starting at line 20 (1-based).
- `read(path)` returns UTF-8 text. `write(path, text)` overwrites the file.
  Example: `write(r"notes.txt", replace_once(read(r"notes.txt"), r"old", r"new"))`.
  The pattern must match exactly once, including overlaps.
- `count_matches(text, pattern)` returns a `u64` count of non-overlapping literal
  matches. Both it and `replace_once` reject empty patterns. They run in
  [native Blood](../../docs/native-blood.md), as do the protocol and other helpers.
- `fh.run([r"git", r"status"])` returns a result with `.code` (signed exit status)
  and `.output` (combined stdout and stderr). A nonzero exit is a result, not an error.
- `fh.parallel` prints labeled results in input order, up to eight commands at once.
  `fh.parallel_capture` returns an indexable buffer of results. Limit each command
  to 4 MiB and each captured batch to 16 MiB. Printed output is limited to 4 MiB
  per cell. Keep large values in bindings and display excerpts.
- An installed `rg` wins. If missing, Blood command helpers use bgrep built into
  `freehands_blood`. The shared `freehands rg` uses bgrep in Blood and ripgrep in the Rust reference.
- In an unpeered live eval without edits, `let id = spawn(fh.argv([r"git", r"status"]))`
  returns a string job ID. The default timeout is 120 seconds. Set a timeout with
  `spawn_for(fh.argv([r"git", r"status"]), "30")`. `poll(id)` returns the string
  `"true"` or `"false"`.
  Collect with `wait(id)` or `await(id)` for JSON text, or stop with `cancel(id)`.
  The host stops outstanding jobs at turn end.

### String commands (compatibility)

- `run(r"git status --short")` returns stdout or fails on nonzero exit.
  `capture(command)` returns JSON text `[exit_code, combined_output]`. There is no
  implicit shell. Simple commands split on whitespace. For exact arguments use
  `fh.argv([r"git", r"diff", r"--", r"my file.txt"])` to encode the JSON array.
- `shell(script)` passes a complete script to Bash on Unix or PowerShell on
  Windows without JSON encoding. Like `run`, it returns stdout or fails on a
  nonzero exit. Use it for shell syntax, not for untrusted arguments.
- `parallel(r#"[["git","status"],["git","diff"]]"#)` returns labeled output.
  `parallel_capture` takes the same JSON text and returns a JSON list of captures.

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
