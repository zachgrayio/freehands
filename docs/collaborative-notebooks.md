# Collaborative notebooks

A **code mode** is the language the agent uses to read files, run commands and make edits. Each session exposes one mode at a time. In a notebook mode, the agent can keep data and functions in a live interpreter between calls. You can watch the agent's work or run your own cells without making a model request.

| Mode | What persists between calls | Example |
|---|---|---|
| [OCaml](ocaml.md) (default) | Bindings and modules. End each phrase with `;;`. | [Grove theme](images/ocaml.png) |
| [JavaScript](#javascript) | Top-level declarations in V8, with top-level `await`. | [Midnight theme](images/code.png) |
| [Starlark](#starlark) | Frozen bindings. Rebind a collection to change it. | [Light theme](images/starlark.png) |
| [Bash](#bash) | Command history only. Each call starts a fresh shell. | [Slate theme](images/bash.png) |

**All modes run as your user, without a sandbox.** A cell can change files and run external programs. Review code before running it, including code from a previous session.

## Share a REPL

1. Start `freehands --tool javascript` in a trusted project. Ask the agent: "Save the response times 84, 410 and 132 in a JavaScript array called `times` and report the maximum."
2. Open **Code** (`/code` in the terminal). You can inspect the agent's cells during its turn. Wait until it finishes before running your own.
3. Enter `const slow = times.filter(ms => ms > 100)` and press **Ctrl+Enter** or choose **Run cell**. Run `slow.length` in the next cell. The result is `2`.
4. Ask the agent to compute the mean of `slow`. It can use your binding directly. It gets a notice that you ran a cell, not a copy of its output as a tool result.

![The agent and user reuse the same JavaScript bindings to analyze route latency](images/code.png)

The interpreter belongs to one session. Other [peers](peering.md) share files, not variables. In a peered session, a cell you run reserves the whole checkout, even for a read. The host cannot infer which paths your code might edit.

## Choose a mode

```sh
freehands code_mode list              # Read installed manifests
freehands code_mode check starlark    # Start and verify a trusted worker
freehands --tool starlark             # Select it at launch
```

Between turns, `/code starlark` switches modes and saves the choice for this session. Switching stops the old worker and its jobs. The next model request includes the new tool, language instructions and a reset notice.

For terminal and desktop sessions, Freehands uses the first available setting: `--tool`, `FREEHANDS_TOOL`, the saved session choice, `tool` in [settings](getting-started.md#settings), then the highest-priority bundled mode. For example, to default to JavaScript and limit concurrent inspections to two:

```json
{"tool": "javascript", "parallel_reads": 2}
```

The notebook checks syntax as you type when the provider supports diagnostics. This sends unsent drafts to a separate local worker, not to the model. Only register providers you trust.

If a mode is missing, check that the host, workers and `code_modes/` directory are [installed together](getting-started.md#install). To add another language, see the [pluggable code mode protocol](code-mode-protocol.md).

## What survives a change?

| Action | Live notebook | Files and history |
|---|---|---|
| Finish a turn | Bindings remain available. Managed jobs stop. | Files and recorded cells remain. |
| Pop a cell | Restore the previous bindings without replay. | File writes and process effects remain. |
| Edit [working context](getting-started.md#shared-context) | Bindings stay live. | Only the next model input changes, not the chat journal. |
| Switch modes or resume after a restart | Start with a fresh interpreter. | Files and recorded history remain. Cells are not replayed. |

A timeout or interruption during live evaluation can reset the interpreter. If a binding disappears, check the current files before rerunning a cell that writes to disk.

## How the agent runs code

- `eval` runs in order. Use it for edits and for operations that depend on earlier bindings. The agent declares [intended edits](peering.md#write-intent-starts-with-the-model) before execution.
- `inspect` runs an independent read in a fresh worker with no live bindings. Consecutive inspections can run concurrently (four by default in bundled modes). Results return in order. Read-only intent is not OS enforcement.
- `stack` lists successful notebook cells. `pop` restores the previous bindings. Neither action is available in Bash.

All bundled modes prefer an installed `rg`. If it is missing, their command helpers use `freehands rg` with the original arguments. This does not put an executable on `PATH`. See [search and shell behavior](ocaml.md#batch-file-discovery) for limitations.

## Bash

Use `freehands --tool bash` for shell commands and pipelines. **Code** shows a read-only history. A `cd`, shell variable or function lasts only for that call. The agent can still reuse files it wrote in a previous call.

## Notebook examples

Each example counts tracked Rust files in a Git checkout. Run the blocks as separate cells. For the equivalent OCaml example, see [Keep the data, return the answer](ocaml.md#keep-the-data-return-the-answer).

### JavaScript

```js
const { stdout } = run("git", ["ls-files"])
const files = stdout.trim().split("\n")
```

```js
const rust = files.filter(path => path.endsWith(".rs"))
await Promise.resolve(rust.length)
```

Use `print` or `console.log` for output. The worker also prints the final expression unless it returns `undefined`. The [JavaScript prompt](../code_modes/javascript/prompt.txt) lists the available helpers. The worker runs strict JavaScript in V8, without Node.js, imports, browser network APIs, WebAssembly or timers. External programs can still access the network.

- `read(path)`, `read_lines(path, start, count)` and `write(path, text)` use UTF-8. `read_many(paths)` prints labeled files. Line numbers start at 1. `count_matches` and `replace_once` follow the [Starlark literal matching rules](#starlark).
- `run(program, args)` returns `{code, stdout, stderr}`. `parallel([[program, ...args], ...])` prints results in order for up to eight commands. `parallel_capture` returns `[code, output]` pairs with combined stdout and stderr.
- Helpers are synchronous. In an unpeered session, to overlap work across cells use `const job = spawn("cargo", ["check"], 300)` in a cell without edits. `poll(job)` reports completion. `wait(job)` returns `{code, output}`. Collect or `cancel(job)` before the turn ends. See the [managed job instructions](../code_modes/javascript/jobs.txt).
- Promises must settle through microtasks before the cell ends. Unhandled rejections fail the cell. **Pending promises reset the notebook**, even for detached tasks. This prevents a continuation from a previous cell from running during a later edit.

`eval` saves top-level declarations, including functions and classes. A later declaration can shadow a name. Closures see their original lexical bindings. `stack` lists successful cells. `pop` restores the previous bindings, including reassigned top-level `let` variables, without replay. A normal cell failure also restores these bindings. Neither operation reverses mutations to objects, private closure state, globals, files or processes.

The worker limits cell output and foreground command streams to 4 MiB each, file reads and combined `parallel_capture` output to 16 MiB, and history to 2,048 cells, 4,096 saved declarations and 512 visible names. The V8 heap budget is 256 MiB. Fixed ArrayBuffers share a 128 MiB budget; resizable buffers are limited to 128 MiB each. These are not process-wide memory limits. Heap exhaustion, timeout or cancellation can reset the live worker.

### Starlark

```python
exit_code, stdout, stderr = run("git", ["ls-files"])
files = stdout.splitlines()
```

```python
rust_files = [f for f in files if f.endswith(".rs")]
len(rust_files)
```

This is [Starlark](../code_modes/starlark/prompt.txt), not Python. Top-level loops, conditionals and comprehensions work; imports, `while` and exception handling do not. `print` and the last non-None expression produce output. Successful evaluations freeze a checkpoint. Rebind a value (`xs = xs + [1]`) rather than mutating a previous cell's list. A failed evaluation does not replace the checkpoint.

`count_matches(text, pattern)` counts non-overlapping literal matches. `replace_once(text, pattern, replacement)` requires exactly one match, including overlaps. Like OCaml, it reports the first two matching positions as 1-based line:byte offsets within the input. Runtime errors identify the cell location separately. Failed cells can still change files and start processes.

`read(path)` and `write(path, text)` use UTF-8. `run(program, args)` takes literal arguments and returns `(exit_code, stdout, stderr)`. Use an explicit shell for shell syntax. `json.encode` and `json.decode` are available. In an unpeered eval without declared edits, `job = spawn("cargo", ["build"], timeout_s=600)` starts a managed job. `poll(job)` reports completion. `wait(job)` returns the exit code and bounded combined output; `cancel(job)` stops it. Collect each job only once. Outstanding jobs stop at turn end.
