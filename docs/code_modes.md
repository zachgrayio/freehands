# Code modes

A session exposes one programming tool to the model. The **Code** tab (`/code` in the terminal) shows what it ran. Select a screenshot below to see each bundled mode in use.

| Mode | Session behavior | Screenshot |
|---|---|---|
| [OCaml](ocaml_mode.md) (default) | Persistent notebook with Shexp. End each phrase with `;;`. | [Grove](images/ocaml.png) |
| [JavaScript](#try-javascript) | V8 notebook with top-level `await`. No Node.js required. | [Midnight](images/code.png) |
| [Starlark](#try-starlark) | Persistent notebook with frozen checkpoints. | [Light](images/starlark.png) |
| Bash | Fresh shell per command. Code shows read-only history, not a REPL. | [Slate](images/bash.png) |

## Share a REPL

Ask the agent to save a value as `peak`. When the agent is idle, open **Code** and run `peak - 100` (`peak - 100;;` in OCaml) with Ctrl+Enter or **Run cell**. Both of you can reuse the same live bindings. The agent gets a notice that you ran a cell, not a model tool result. Tell it which binding to use next.

During a turn the notebook is read-only. **Pop** restores previous bindings, not files or process effects. History survives a restart; live bindings do not. [Peers](peering.md) have separate interpreters. A human cell reserves the entire checkout in a peered session, even for a read.

## Select a provider

```sh
freehands code_mode list
freehands --tool javascript
```

Between turns, `/code starlark` switches and saves the mode for this session. Switching stops the old worker and its managed jobs and clears bindings, not files or chat. The next request includes the new tool, instructions and a reset notice.

Launch precedence: `--tool`, `FREEHANDS_TOOL`, saved session mode, `tool` in [settings](getting-started.md#settings), bundled priority. For example, to default to JavaScript with two concurrent read workers:

```json
{"tool": "javascript", "parallel_reads": 2}
```

`inspect` calls run independent reads in fresh workers (default concurrency four if supported, otherwise one). Use `eval` for ordered work or writes. The host manages [edit declarations](peering.md#write-intent-starts-with-the-model), deadlines, output previews and jobs. There is no daemon or security sandbox. Bundled and external executables use the same [protocol](#protocol-v1).

## Build and distribute

`cargo build --locked` builds the host only. Build one provider with `cargo build --locked -p freehands_starlark`, or build the distribution with `cargo xtask build`. Each provider stages its manifest under `code_modes/` beside the binaries. Run `cargo xtask run -- code_mode list` to inspect the distribution.

Use `cargo xtask run --release` to build and launch together. Pass Freehands options after `--`. To verify and install all workers alongside the application use `cargo xtask install` (or `cargo xtask install --root DIR` to install into `DIR/bin`). This replaces matching files; close running copies before upgrading on Windows. Cargo does not track this installation. Plain `cargo install --path .` installs the host alone.

For a headless install, use `cargo xtask install --no-default-features` (optionally with `--root DIR`). This disables default features and skips the standalone GUI crate while still building, installing and checking all bundled workers. Normal installs include the GUI.

`cargo xtask package` creates a native release archive and verifies its contents after extraction. `cargo xtask package --check` performs the same checks on a disposable debug archive. Both check the full distribution and each provider in isolation.

Extract a release into a **trusted, private directory** and keep its layout intact. Add that directory to PATH rather than copying just `freehands`. The host discovers `code_modes/NAME.toml` beside itself, not relative to the current project. Of the available bundled providers the highest `priority` wins by default. User registrations require explicit selection. The bundled manifests reference `../freehands_NAME` (`.exe` on Windows).

## Try JavaScript

Run `cargo xtask run -- --tool javascript` or switch with `/code javascript` after building the distribution. To build only the worker, run `cargo build --locked -p freehands_javascript`. The worker links [rusty_v8](https://github.com/denoland/rusty_v8), which downloads a prebuilt native library on supported targets. The host does not link V8. Node.js is not required.

Run these cells separately:

```js
const { stdout } = run("git", ["ls-files"])
const files = stdout.trim().split("\n")
```

```js
const rust = files.filter(path => path.endsWith(".rs"))
await Promise.resolve(rust.length)
```

Use `print` or `console.log` for output. The worker also prints the final expression unless it returns `undefined`. The [JavaScript prompt](../code_modes/javascript/prompt.txt) lists the available helpers. This is strict JavaScript, not Node.js. It has no imports, network API, WebAssembly or timers.

- `read(path)`, `read_lines(path, start, count)` and `write(path, text)` use UTF-8. `read_many(paths)` prints labeled files. Line numbers start at 1. `count_matches` and `replace_once` follow the Starlark literal matching rules below.
- `run(program, args)` returns `{code, stdout, stderr}`. `parallel([[program, ...args], ...])` prints results in order for up to eight commands. `parallel_capture` returns `[code, output]` pairs with combined stdout and stderr.
- Helpers are synchronous. In an unpeered session, to overlap work across cells use `const job = spawn("cargo", ["check"], 300)` in a cell without edits. `poll(job)` reports completion. `wait(job)` returns `{code, output}`. Collect or `cancel(job)` before the turn ends. See the [managed job instructions](../code_modes/javascript/jobs.txt).
- Promises must settle through microtasks before the cell ends. Unhandled rejections fail the cell. **Pending promises reset the notebook**, even for detached tasks. This prevents a continuation from a previous cell from running during a later edit.

`eval` saves top-level declarations, including functions and classes. A later declaration can shadow a name. Closures see their original lexical bindings. `stack` lists successful cells. `pop` restores the previous bindings, including reassigned top-level `let` variables, without replay. A normal cell failure also restores these bindings. Neither operation reverses mutations to objects, private closure state, globals, files or processes. `inspect` runs in a fresh worker.

The worker limits cell output and foreground command streams to 4 MiB each, file reads and combined `parallel_capture` output to 16 MiB, and history to 2,048 cells, 4,096 saved declarations and 512 visible names. The V8 heap budget is 256 MiB. Fixed ArrayBuffers share a 128 MiB budget; resizable buffers are limited to 128 MiB each. These are not process-wide memory limits. Heap exhaustion, timeout or cancellation can reset the live worker.

For a checksum-verified build on a release platform, use `bash tools/ci/v8.sh cargo xtask build`. The first run caches the native archive under Cargo home. `cargo fetch` alone does not fetch that archive.

## Try Starlark

Run `freehands --tool starlark`. Open **Code** in the GUI or `/code` (alias `/notebook`) in the TUI. When idle, run each block with **Ctrl+Enter** or **Run cell**:

```python
exit_code, stdout, stderr = run("git", ["ls-files"])
files = stdout.splitlines()
```

```python
rust_files = [f for f in files if f.endswith(".rs")]
len(rust_files)
```

The [Starlark prompt](../code_modes/starlark/prompt.txt) explains the dialect and command helpers to the model. Bash and the JavaScript, OCaml and Starlark helpers prefer an installed `rg`. If missing, they use the host's `freehands rg` with the original arguments. This works with `run`, `spawn`, and Bash scripts passed with `-c` or `-lc`. No executable is added to PATH. Third-party plugins can use `FREEHANDS_EXE` with `rg` as the first argument.

`print` and the last non-None expression produce output. Successful evaluations freeze a checkpoint. Rebind a value (`xs = xs + [1]`) rather than mutating a previous cell's list. A failed evaluation does not replace the checkpoint. `pop` restores bindings, **not** filesystem or process effects. `inspect` uses a fresh worker with no live bindings.

`count_matches(text, pattern)` counts non-overlapping literal matches. `replace_once(text, pattern, replacement)` requires exactly one match, including overlaps. Like OCaml, it reports the first two matching positions as 1-based line:byte offsets within the input. Runtime errors identify the cell location separately. Failed cells can still change files and start processes.

`read(path)` and `write(path, text)` use UTF-8. `run(program, args)` takes literal arguments and returns `(exit_code, stdout, stderr)`. Use an explicit shell for shell syntax. `json.encode` and `json.decode` are available. In an unpeered eval without declared edits, `job = spawn("cargo", ["build"], timeout_s=600)` starts a managed job. `poll(job)` reports completion. `wait(job)` returns the exit code and bounded combined output; `cancel(job)` stops it. Collect each job only once. Outstanding jobs stop at turn end.

## Install a trusted executable

A plugin can execute arbitrary code as your user. Review its manifest, model instructions, executable and dependencies first. Keep them outside model-editable workspaces. A manifest is not a permissions policy. Do not use an untrusted Freehands home.

1. Copy [code_modes/examples/python](../code_modes/examples/python) to a trusted directory. Set `command` in `plugin.toml` to the absolute path of Python 3.8+ (use a TOML literal string for Windows paths).
2. From the directory containing your copy, run:

   ```sh
   freehands code_mode add python ./python
   freehands code_mode list
   freehands code_mode check python
   freehands --tool python
   ```

3. Run `freehands code_mode remove python` to delete the managed registration. This does not delete the executable or directory. If selected as your default, change the setting before removing it.

`add` writes a resolved manifest to `$FREEHANDS_HOME/code_modes/NAME.toml` (default home `~/.freehands`). It does not copy or run code. Reinstall after changing the original manifest. Alternatively place the files directly in `code_modes/NAME/` with a `plugin.toml`; remove that manual installation yourself. Freehands does not search project directories. `list` and Settings read valid manifests without starting workers. `check` **runs** the worker in a temporary directory, verifies the handshake and, if supported, tests draft checking in another worker. It does not evaluate a cell.

```toml
name = "python"
protocol = 1
command = "/usr/bin/python3"
args = ["-I", "-u", "{plugin}/worker.py"]

[editor]
extension = "py"
example = "x = 21"
keywords = "def if else for in return True False None len print list dict range import"

[capabilities]
persistent = true
bindings = true
diagnostics = true
```

Use 1-64 lowercase ASCII letters, digits, `-` or `_` for the name. Bundled IDs take precedence. Commands are absolute or relative to the manifest, **not** searched on PATH. `{plugin}` expands to the directory containing the manifest. The working directory at evaluation is the workspace. Use `args` for separate arguments, not a shell command. Use `label` for a display name and `description` for the model-facing tool summary. A `terminator` requires a source suffix. All providers use `{action, code}` for evaluation and send `execute` frames.

## Protocol v1

```mermaid
sequenceDiagram
    participant H as Freehands
    participant P as Prompt worker
    participant W as Execution worker
    H->>P: prompt
    P-->>H: prompt with instructions
    Note over P: Discard worker
    H->>W: initialize
    W-->>H: ready with capabilities
    loop One call at a time
        H->>W: execute with output path
        Note over W: Write and flush output file
        W-->>H: completed with status and optional bindings
    end
```

Only persistent workers repeat the loop. Inspection and draft checks never use the live interpreter.

The [Rust types and framing helpers](../code_modes/protocol/src/lib.rs) and [Python example](../code_modes/examples/python/worker.py) implement this contract. Use binary stdin and stdout. Each frame has a **four-byte unsigned big-endian byte length**, then exactly that many bytes of UTF-8 JSON, with no delimiter. Flush each frame. Maximum body: 16 MiB from host, 2,000,000 bytes from worker. Reserve stdout exclusively for frames. Do not let evaluated programs or their descendants inherit either control pipe. EOF between messages means shutdown. The host may terminate a worker without notice.

### Startup prompt

Freehands asks the selected worker for its language prompt once at startup, before the first model request. This is a separate first-frame exchange in a disposable, supervised worker, not a cell or a request on the live interpreter:

```json
{"type":"prompt","protocol":1}
{"type":"prompt","protocol":1,"name":"python","instructions":"Evaluate Python in a persistent interpreter. Use print for output."}
```

Return nonblank `instructions`. Workers with `managed_jobs` may also return a `jobs` string. The host appends that section only for unpeered sessions. Limit both strings together to 16 KiB. The host verifies the name and version and caches the result in memory for this launch. No prompt cache file is needed. `code_mode check` exercises the same request; listing modes and viewing saved cells do not run plugins.

### Handshake

Host first, then worker:

```json
{"type":"initialize","protocol":1}
{"type":"ready","protocol":1,"name":"python","capabilities":{"persistent":true,"bindings":true,"diagnostics":true}}
```

The host uses the manifest to build a schema before any code runs. Each new worker must confirm the same name, version and capability flags within ten seconds. A Windows worker behind a launcher should include its own numeric `pid` in `ready`. The host verifies job membership before evaluation and keeps both processes under supervision. Missing flags default to false. All workers support `eval`.

| Flag | Contract |
|---|---|
| `persistent` | Reuse one live worker per session. Otherwise start a new worker for each call. |
| `diagnostics` | Parse drafts without evaluating them in a disposable worker. |
| `inspect` | Allow independent read-only evaluations on fresh workers, subject to host parallelism. A read-only declaration is not OS enforcement. |
| `bindings` | Return the current binding snapshot with each result. |
| `stack` | List successful cells in order. |
| `pop` | Restore the previous checkpoint without replaying code. |
| `managed_jobs` | Permit in-cell job requests. Host policy can still reject a spawn. |

`bindings`, `stack`, `pop` and `managed_jobs` require `persistent`. The host serializes live calls. Workers never have two outstanding evaluations on a single pipe.

### Editor and draft checks

**Code** and `/code` use the optional `[editor]` registration without running a worker. `extension` selects a built-in syntax grammar (e.g. `py`, `ml`, `sh`); unknown extensions use plain text. `keywords` is whitespace-separated and merged with live binding names for Tab completion. `example` is shown in an empty notebook.

Only workers advertising `diagnostics` receive unsent drafts. After a 350 ms pause, the host starts a separate supervised worker in a temporary directory for a nonblank draft up to 32 KiB. It sends:

```json
{"type":"initialize","protocol":1,"check_only":true}
```

Reply with the usual `ready` frame. The host then sends one `check` and expects one `diagnostics` response within the three-second overall deadline:

```json
{"type":"check","code":"x = )"}
{"type":"diagnostics","errors":[{"start":4,"end":5,"message":"Unexpected ')'"}]}
```

Parse only. Do not evaluate, request jobs, or access the live notebook. Send `errors: []` for valid syntax. Return at most 64 errors, with half-open UTF-8 byte offsets into the draft and a nonempty message of at most 4096 bytes. Checks are advisory; edits cancel stale requests. Plugins are trusted native processes, not sandboxed.

### Evaluation

```json
{"type":"execute","action":"eval","code":"x = 42","description":"Define x","output":"/absolute/session/outputs/cell.txt","env":[]}
{"type":"completed","status":0,"depth":1,"bindings":[["Values","x","int"]]}
```

Actions: `eval`, `inspect`, `stack`, `pop`. The last two have empty code. `env` contains `[key,value]` pairs for this call only. Restore the environment and working directory afterwards. Write combined output to the supplied file, truncate it even for empty output and flush before replying. Do not put evaluation output in a control frame. The host manages edit declarations and deadlines.

Return `status` zero on success, nonzero on evaluation failure. `depth` is the number of successful evaluations still on the stack (required for `stack` or `pop`; otherwise the host counts successful cells). Return at most 512 `[group,name,detail]` rows; groups are `Values`, `Functions`, `Modules`, `Types`. Limit names to 1,024 UTF-8 bytes and details to 4,096 bytes, within the overall frame limit. Omit `bindings` if unsupported. Do not serialize whole objects or invoke user printers when generating previews.

A fatal worker error is `{"type":"error","message":"..."}`. An invalid frame, lost worker or timeout discards the affected worker. Freehands never replays the cell. Stop all foreground helpers before completion. On Unix, if a census finds survivors the host can send `{"type":"drain"}`. Reap them and reply `{"type":"drained"}`; otherwise report a fatal error. The host verifies cleanup again and can discard the worker.

### Managed jobs

During an evaluation the worker can send a job request **instead of** a completion, wait for a `job_result`, then continue the cell. Example exchange:

```json
{"type":"job","request":{"op":"spawn","program":"git","args":["status"],"timeout_s":30}}
{"type":"job_result","result":1}
{"type":"job","request":{"op":"await","id":1}}
{"type":"job_result","result":{"code":0,"output":"..."}}
```

`spawn` returns an integer ID. `poll` with `id` returns a boolean, `await` collects the result, `cancel` stops and collects it and returns null. Errors have `result` equal to `{"error":"..."}`. Use 1 to 86,400 seconds and at most eight outstanding jobs. These jobs belong to the host, not the worker's foreground process group. A notebook reset, interruption or turn end stops uncollected jobs.
