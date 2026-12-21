# Collaborative notebooks

Freehands gives the agent one programming language at a time, called its **code mode**. In OCaml, JavaScript and Starlark, the agent runs code in a persistent interpreter. Each block it runs is a **cell**. Variables and functions defined in a successful cell are available in later cells, including cells you run yourself.

Open **Code** (`/code` in the terminal) to follow the agent's work. You can leave the programming to the agent or use the same interactive prompt, called a REPL, between turns. Running a cell yourself makes no model request.

**Code runs as your user without a sandbox.** Both your cells and the agent's can change files and run external programs. Use a trusted directory.

## Share a REPL

Suppose each route in a web service should respond within 100 milliseconds. You want the agent to identify the slow routes, then you want to check one of them yourself. The agent can keep the original measurements in memory even if it reports only the route names in chat.

### Prepare the sample

In an empty directory, save the following as `routes.json`. Each row is one measurement, with `ms` in milliseconds. No server or project dependencies are needed.

```json
[
  {"path": "/search", "ms": 230},
  {"path": "/health", "ms": 8},
  {"path": "/profile", "ms": 57},
  {"path": "/export", "ms": 410},
  {"path": "/settings", "ms": 68}
]
```

Start `freehands --tool javascript` in that directory. The same example works in the desktop app: select the directory and enter `/code javascript` in chat before you start.

### Ask the agent to find slow routes

In **Chat**, send this request:

> Read routes.json into a JavaScript variable named `routes`. Save the full records for routes over 100 ms in `slow`, in file order. Tell me just their paths.

Open **Code** to see what the agent ran. Its code may differ from the two cells below. If `routes` and `slow` already appear under **Environment**, [go straight to your calculation](#check-the-export-route-yourself). Otherwise, run the following cells one at a time with **Ctrl+Enter** or **Run cell**.

**Cell 1:** Read the file and count the measurements.

```js
const routes = JSON.parse(read("routes.json"))
routes.length
```

The result is `5`. The interpreter keeps all five records in `routes`.

**Cell 2:** Keep the records that exceed the budget, but display only their paths.

```js
const slow = routes.filter(r => r.ms > 100)
slow.map(r => r.path)
```

The result is `["/search", "/export"]`. The call to `map` did not replace `slow` with a list of strings. Each entry still has both a `path` and an `ms` value.

### Check the export route yourself

Once the agent is idle, look for `slow` under **Environment** in **Code**. Type the following in the cell editor and press **Ctrl+Enter** or select **Run cell**:

```js
slow[1].ms - 100
```

The result is **310**. JavaScript counts from zero, so `slow[1]` is the second record, `/export`. It took 410 ms, which is 310 ms over budget. You used the agent's data without reading the file again.

![Code shows two Agent cells and a You cell returning 310. Environment lists routes and slow.](images/code.png)

### Give the agent a value to reuse

Try raising the budget to 250 ms. Run another cell in **Code**:

```js
const revisedBudget = 250
```

This cell defines a variable without printing a result. Check that `revisedBudget` appears under **Environment**, then press **Esc** to return to **Chat** and ask:

> Using `routes` and my `revisedBudget` variable, which routes are still over budget, and by how much?

Only `/export` is over the new limit, by **160 ms**. Name the variable in your message because Freehands tells the agent that you ran a cell, but does not send the cell's code or output as a tool result.

The variables belong to this session. You can [remove the agent's earlier calculation from context](getting-started.md#remove-one-tool-result) without losing `routes` or `slow`. Other [peers](peering.md) can read `routes.json` but cannot see your variables.

## Choose a mode

Use the `--tool` flag when you start Freehands, or enter `/code NAME` in chat between turns. `/code` on its own opens the current notebook or command history.

| Mode | Switch in chat | What persists between calls |
|---|---|---|
| [OCaml](#ocaml) (default) | `/code ocaml` | Values, functions and modules. End each phrase with `;;`. |
| [JavaScript](#share-a-repl) | `/code javascript` | Top-level declarations in V8. |
| [Starlark](#starlark) | `/code starlark` | Frozen values. To change a collection, assign a new one. |
| [Bash](#bash) | `/code bash` | Command history only. Each call starts a fresh shell. |

To check which modes are installed and start a session with Starlark, run these commands in your shell:

```sh
freehands code_mode list              # Read installed manifests
freehands code_mode check starlark    # Start and verify a trusted worker
freehands --tool starlark             # Select it at launch
```

Switching modes saves your choice for this session and stops the old interpreter and its jobs. Freehands tells the agent which language to use next and that its old variables are gone.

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
| Choose **Pop** in **Code** | Restore the variables and functions from before the last successful cell, without rerunning code. | File writes and process effects remain. |
| Edit [working context](getting-started.md#shared-context) | Bindings stay live. | Only the next model input changes, not the chat journal. |
| Switch modes or resume after a restart | Start with a fresh interpreter. | Files and recorded history remain. Cells are not replayed. |

For example, choosing **Pop** just after defining `revisedBudget` removes that variable but leaves `routes` and `slow` available. It does not undo changes you made to a file or mutations to an existing object.

A timeout or interruption during live evaluation can reset the interpreter. If a binding disappears, check the current files before rerunning a cell that writes to disk.

## How the agent runs code

- `eval` runs in order. The agent uses it for edits and for work that depends on earlier cells. The agent declares [intended edits](peering.md#write-intent-starts-with-the-model) before execution.
- `inspect` runs an independent read in a fresh worker with no live bindings. Consecutive inspections can run concurrently (four by default in bundled modes). Results return in order. Freehands expects these calls to be read-only, but the operating system does not prevent writes.
- `stack` lists successful notebook cells. `pop` restores the previous bindings. Neither action is available in Bash.

In a peered session, a cell **you** run reserves the entire checkout, even if it only reads data. Unlike the agent, you do not submit a list of paths with each cell.

All bundled modes prefer an installed `rg`. If it is missing, their command helpers use `freehands rg` with the original arguments. This does not put an executable on `PATH`. See [search and shell behavior](ocaml.md#batch-file-discovery) for limitations.

## The same measurements in other modes

Each example below starts from the same five response times. The question is simpler this time: how far above 100 ms was the slowest response? These examples need no files. Switch modes in chat before each example; switching clears the previous interpreter's variables.

### OCaml

OCaml is the default. Enter `/code ocaml` to switch back to it. Run the following as two separate cells. The `;;` ends each OCaml phrase.

```ocaml
let peak = List.fold_left max 0 [230; 8; 57; 410; 68];;
```

The first cell defines `peak` as the integer `410`. The second uses it:

```ocaml
peak - 100;;
```

The result is `310`. See the [OCaml guide](ocaml.md) for a larger example that keeps a Git file list and a reusable function in memory.

![OCaml notebook with peak bound to 410 and a follow-up cell returning 310](images/ocaml.png)

### Starlark

Switch with `/code starlark`. Run this cell to save and display the maximum:

```python
peak = max([230, 8, 57, 410, 68])
peak
```

The result is `410`. Run the next cell to get the same `310` ms difference:

```python
peak - 100
```

![Starlark notebook with peak listed in Environment and the result 310](images/starlark.png)

### Bash

Switch with `/code bash`. Ask the agent to find the largest of the five measurements. For example, this pipeline sorts the values numerically in descending order and prints the first one:

```bash
printf '%s\n' 230 8 57 410 68 | sort -nr | head -1
```

The result is `410`. **Code** shows the command, output and exit status. There is no cell editor in Bash. Each command starts a fresh shell, so even if the agent assigned `peak`, a later call would need to compute it again or read it from a file.

![Bash command history showing the pipeline, output 410 and exit status 0](images/bash.png)

## Working with repository files

The next two examples count tracked Rust files. Start in a Git checkout, not the empty directory from the latency example. Run each block as a separate cell. The result depends on your checkout: if Git tracks `src/main.rs`, `tests/api.rs` and `README.md`, both examples return `2`.

### JavaScript file helpers

Switch with `/code javascript`. The first cell captures Git's output rather than printing every filename.

```js
const { stdout } = run("git", ["ls-files"])
const files = stdout.trim().split("\n")
```

The second cell filters the saved paths and prints the count.

```js
const rust = files.filter(path => path.endsWith(".rs"))
rust.length
```

Use `print` or `console.log` for output. The worker also prints the final expression unless it returns `undefined`. The [JavaScript prompt](../code_modes/javascript/prompt.txt) lists the available helpers. The worker runs strict JavaScript in V8, without Node.js, imports, browser network APIs, WebAssembly or timers. External programs can still access the network.

- `read(path)`, `read_lines(path, start, count)` and `write(path, text)` use UTF-8. `read_many(paths)` prints labeled files. Line numbers start at 1. `count_matches` and `replace_once` follow the [Starlark literal matching rules](#starlark-file-helpers).
- `run(program, args)` returns `{code, stdout, stderr}`. `parallel([[program, ...args], ...])` prints results in order for up to eight commands. `parallel_capture` returns `[code, output]` pairs with combined stdout and stderr.
- Helpers are synchronous. In an unpeered session, to overlap work across cells use `const job = spawn("cargo", ["check"], 300)` in a cell without edits. `poll(job)` reports completion. `wait(job)` returns `{code, output}`. Collect or `cancel(job)` before the turn ends. See the [managed job instructions](../code_modes/javascript/jobs.txt).
- Promises must settle through microtasks before the cell ends. Unhandled rejections fail the cell. **Pending promises reset the notebook**, even for detached tasks. This prevents a continuation from a previous cell from running during a later edit.

`eval` saves top-level declarations, including functions and classes. A later declaration can shadow a name. Closures see their original lexical bindings. `stack` lists successful cells. `pop` restores the previous bindings, including reassigned top-level `let` variables, without replay. A normal cell failure also restores these bindings. Neither operation reverses mutations to objects, private closure state, globals, files or processes.

The worker limits cell output and foreground command streams to 4 MiB each, file reads and combined `parallel_capture` output to 16 MiB, and history to 2,048 cells, 4,096 saved declarations and 512 visible names. The V8 heap budget is 256 MiB. Fixed ArrayBuffers share a 128 MiB budget; resizable buffers are limited to 128 MiB each. These are not process-wide memory limits. Heap exhaustion, timeout or cancellation can reset the live worker.

### Starlark file helpers

Switch with `/code starlark`. Unlike the JavaScript helper, `run` returns a tuple. The first cell unpacks the exit code and both output streams.

```python
exit_code, stdout, stderr = run("git", ["ls-files"])
files = stdout.splitlines()
```

The second cell counts only paths ending in `.rs`:

```python
rust_files = [f for f in files if f.endswith(".rs")]
len(rust_files)
```

This is [Starlark](../code_modes/starlark/prompt.txt), not Python. Top-level loops, conditionals and comprehensions work; imports, `while` and exception handling do not. `print` and the last non-None expression produce output. Successful evaluations freeze a checkpoint. Rebind a value (`xs = xs + [1]`) rather than mutating a previous cell's list. A failed evaluation does not replace the checkpoint.

`count_matches(text, pattern)` counts non-overlapping literal matches. `replace_once(text, pattern, replacement)` requires exactly one match, including overlaps. Like OCaml, it reports the first two matching positions as 1-based line:byte offsets within the input. Runtime errors identify the cell location separately. Failed cells can still change files and start processes.

`read(path)` and `write(path, text)` use UTF-8. `run(program, args)` takes literal arguments and returns `(exit_code, stdout, stderr)`. Use an explicit shell for shell syntax. `json.encode` and `json.decode` are available. In an unpeered eval without declared edits, `job = spawn("cargo", ["build"], timeout_s=600)` starts a managed job. `poll(job)` reports completion. `wait(job)` returns the exit code and bounded combined output; `cancel(job)` stops it. Collect each job only once. Outstanding jobs stop at turn end.
