# Code modes

A code mode is a language runtime the model invokes directly as its tool. New sessions default to [Auto mode](#auto-mode), letting the model pick the right code mode for each step rather than forcing every task through a shell.

The bundled Blood, C++, JavaScript, OCaml, SQL and Starlark modes keep live interpreters across turns. So does [optional Python](../code_modes/optional/python/README.md). You and the agent can reuse variables and helpers in the same session, either [inline in Chat](#inline-notebook) or in the dedicated worksheet (`/code`). Bash starts a fresh shell for each call.

**Code runs as your user, without a sandbox.** Only use trusted projects and providers.

## Inline notebook

Chat opens in notebook mode in both `freehands` and `freehands --gui`. Use `/notebook` to switch between notebook and classic layouts, even during a turn, or start with `--notebook=false` for classic Chat. This changes only the display. It does not restart interpreters or change the tools available to the agent. Use `/code` for the dedicated worksheet.

This scripted weather example runs real cells in the seven bundled modes plus Python. To get the same **Auto · 8/8** setup, select Python alongside the bundled modes under `auto_providers` in `/settings`, choose **Apply** and approve the [mise installation](optional-code-modes-mise.md).

![Eight collapsed cells in Chat with Blood and Python bindings in Environment](images/notebook/default.png)

[All cells expanded, including a four-column weather table](images/notebook/overview.png) · [Bash](images/notebook/bash.png) · [Blood](images/notebook/blood.png) · [Python](images/notebook/python.png) · [JavaScript](images/notebook/javascript.png) · [Starlark](images/notebook/starlark.png) · [OCaml](images/notebook/ocaml.png) · [C++](images/notebook/cpp.png) · SQL ([compact](images/notebook/sql-compact.png) / [expanded](images/notebook/sql.png)).

- **Read the document.** Cells start collapsed. Click a heading to show or hide its code, output and process tree. Long source and output previews expand independently. Cell numbers belong to each persistent runtime. An isolated inspection does not add bindings. Markdown examples never execute.
- **Inspect a run.** Each cell shows CPU and RAM when sampled. These are percentages of machine capacity; completed cells keep the last sample, not the peak. Click **Processes** below the result to see observed PIDs, programs and arguments. Bash shells and JavaScript, Python and Starlark helpers report direct launches. Other descendants are sampled on Windows, Linux and macOS, so short-lived processes may be missing. On macOS the sampler reports process names and parent links; arguments come from direct launches. The tree shows up to 128 processes. Arguments may be clipped or hidden and are not added to saved process records. The original cell source still goes into session history. Resuming shows sampled names and available parent links, not captured arguments.
- **Inspect the session.** Click the divider or drag it right to close the pane. Click the remaining tab to restore its width. On narrow screens the pane opens over the feed. Environment shows current bindings by provider, not historical snapshots. Filter by name or click a provider to fold it. Click **Cells** to see the outline, then click a cell to expand it in the document.
- **Choose an input.** The composer starts in **Ask ▾**. Click the label or press **Alt+↓** to select an enabled provider. Each input keeps its draft. **Tab** accepts the grey completion for a live binding or keyword. **Shift+Enter** or **Alt+Enter** inserts a newline.
- **Edit a worksheet.** In `/code`, click within the draft to place the cursor. After a successful evaluation, **Ctrl+Y** recalls the submitted cell without running it. On the last visible result grid, **Alt+←/→** shifts columns, **Alt+↑/↓** changes pages, **Alt+Home/End** jumps to the first or last cached page, and **Alt+E** exports CSV in the current sort order.
- **Run a cell between turns.** **Enter** and **Run cell** run the code locally without a model request. The border is grey during a syntax check, green on success, and red for a failed check. If you press Enter during a check, the cell runs only after the check passes. Editing cancels that pending run. **Ctrl+Enter** bypasses the check. **Esc** stops a running cell or returns from editing to Ask.
- **Check scope.** Checks parse unsent code without executing it. A green border does not guarantee that names exist or execution will succeed. Providers without diagnostics keep the ordinary border and allow Enter without checking.
- **Explore a table.** Click a header to sort. Use the arrows to page through the table, or click **Show more** to expand the six-row page to the full inline preview (up to 50 rows). **Show less** returns to the first page without losing your sort. For more cached rows and CSV export, open **Code**. Resuming a session shows saved text rather than live grids and never reruns the code.

## Share a REPL

In this [JavaScript example](#prepare-the-sample), the agent finds two routes over a 100 ms latency budget: `/search` at 230 ms and `/export` at 410 ms. It keeps both records in `slow` and prints their paths.

```js
// Agent
const routes = JSON.parse(read("routes.json"))
const slow = routes.filter(r => r.ms > 100)
slow.map(r => r.path)
// ["/search", "/export"]
```

How far over budget was `/export`? Between turns, select **JavaScript** from **Ask ▾** in Chat, enter this cell and press **Enter**. In the dedicated `/code` worksheet, use **Ctrl+Enter** or **Run cell** instead:

```js
// You
slow[1].ms - 100
// 310
```

The agent can reuse your work too. Define `const revisedBudget = 250` in another cell, then ask in chat: "Which routes exceed `revisedBudget`?" Only `/export` does, by 160 ms.

![JavaScript notebook showing the agent's two cells, your calculation and the shared variables](images/code.png)

### Prepare the sample

To try it, save this as `routes.json` and start `freehands --tool javascript` in the same directory.

```json
[
  {"path": "/search", "ms": 230},
  {"path": "/health", "ms": 8},
  {"path": "/profile", "ms": 57},
  {"path": "/export", "ms": 410},
  {"path": "/settings", "ms": 68}
]
```

Ask the agent to save the measurements as `routes` and the records over 100 ms as `slow`, in file order. Check **Environment** for both variables before running your cell.

## Choose a mode

In Ask mode, the bottom edge of the composer shows the agent’s active code mode. Click that label with an empty prompt to see the `/code` choices. The **Ask** dropdown only changes how you submit your own input. New sessions use Auto unless you set another default. Resuming a session keeps its saved mode unless you override it at launch.

Use `freehands --tool NAME` at launch or `/code NAME` between turns. Switching modes saves your choice for this session and resets the interpreter.

| Mode | Switch in chat | Behavior | Screenshot |
|---|---|---|---|
| [OCaml](ocaml.md) | `/code ocaml` | Persistent bindings and modules. End each phrase with `;;`. | [Grove](images/ocaml.png) |
| JavaScript | `/code javascript` | Persistent V8 interpreter with top-level `await`. | [Midnight](images/code.png) |
| Starlark | `/code starlark` | Saved values are frozen. Rebind collections instead of mutating them. | [Light](images/starlark.png) |
| [Python](../code_modes/optional/python/README.md) | `/code python` | Optional via mise. Persistent CPython with native helpers, NumPy and Polars. Browse or export DataFrames and 2-D arrays. | [Midnight](images/notebook/python.png) |
| [SQL](../code_modes/sql/README.md) | `/code sql` | Share an in-memory database. Preview multiple queries and browse or export the last result. No Pop. | [Midnight](images/notebook/sql.png) |
| [C++](../code_modes/cpp/README.md) | `/code cpp` | Persistent C++20 LLVM ORC JIT with a [bundled zero-SDK toolchain](../code_modes/cpp/README.md#bundled-sdk). | [Midnight](images/notebook/cpp.png) |
| [Blood](../code_modes/blood/README.md) | `/code blood` | Persistent bytecode VM with typed bindings, a [file and command prelude](../code_modes/blood/README.md#host-helpers) and an embedded standard library. No Pop. | [Midnight](images/notebook/blood.png) |
| Bash | `/code bash` | Fresh shell per call. **Code** shows read-only history. | [Slate](images/bash.png) |

**Optional and custom modes:** Freehands also ships [Python](../code_modes/optional/python/README.md), [Babashka](../code_modes/optional/babashka/README.md) (Clojure) and [nbb](../code_modes/optional/nbb/README.md) (ClojureScript) as pending providers, and supports drop-in or registered third-party workers. Run `freehands code_mode list` to see installed and pending modes, or see [Optional code modes, provider registry & mise](optional-code-modes-mise.md) to enable them via `/code`, `/settings`, or the CLI.

## Auto mode

New sessions default to **auto**. Enter `/code auto` between turns to switch back from a single provider. The agent chooses a provider for each operation, not for the repository language. It can reuse one notebook or call several providers in one response. For example, it can inspect files with Bash while running a JavaScript inspection, build a table in SQL, edit a file with OCaml and query the same SQL table later. All providers see the same workspace files. Bindings, jobs and interpreter resets belong to individual providers.

The Auto label shows how many providers are ready out of those requested. For example, if you selected two providers and both are available, it shows **Auto · 2/2**. If Auto skips a provider, press **F5** to see its name and the reason. Providers you left out of your list do not count as failures.

[Expanded notebook](images/notebook/overview.png) · [Desktop view](images/auto.png)

![The /code worksheet with eight language tabs, live Blood bindings and a draft cell](images/code-auto.png)

`freehands exec` and `freehands acp` also default to Auto. On a cold start, Freehands probes the bundled providers (or your `auto_providers` list) and offers the model one tool per available provider. To skip the other probes and expose just one tool, use `--tool NAME` or set `"tool"` in `config.json`.

- `/code` opens **Code**. Click a language tab, scroll over the tab strip, press **Alt+1** through **Alt+9**, or cycle with **Ctrl+PageUp** / **Ctrl+PageDown**. `/code view NAME` opens an enabled provider directly, even during a turn (read-only). Switching tabs does not start an interpreter, change the agent's tools, or clear another draft. With one provider the strip is hidden.
- **○** means unused, **●** shows the live cell count, **◇** marks inspection or command results without a live interpreter, and **↺** marks saved results from a previous session. A spinner means running and **!** marks a failed evaluation or reset. Each tab has its own worksheet, bindings (when supported) and **F6** history. Switching languages in History keeps History open. You can follow the agent during a turn and run cells with **Ctrl+Enter** between turns. **Tab** still completes code.
- **Inspect · isolated** shows recent read-only calls alongside live cells. These workers exit after each call. Their variables never appear in the live environment or completions. The worksheet keeps the last 12 inspection previews per provider. Use **F6** for older results.
- **Bash** runs each command in a fresh shell. The tab shows the latest command result, not persistent bindings. Use **F6** for older commands.
- `/code sql` **switches to SQL only**. Changing modes, including entering or leaving auto, closes all previous interpreters and their jobs. Saved history remains. Resuming a session starts with empty notebooks.
- Auto uses bundled providers by default. Open `/settings` → `auto_providers` to select providers, or set `auto_providers` in `$FREEHANDS_HOME/config.json`:

```json
{"tool": "auto", "auto_providers": ["bash", "ocaml", "sql"], "parallel_reads": 4}
```

To choose a subset for one run, use `freehands exec --auto-providers sql,ocaml "Summarize the CSV files"` or set `FREEHANDS_AUTO_PROVIDERS=sql,ocaml`. The list implies Auto and sets the tool and tab order. The flag overrides the environment, which overrides `config.json`. An explicit single `--tool` overrides the environment list. Do not combine a single `--tool` with `--auto-providers`.

Only list providers you trust to execute. At startup, Freehands probes provider instructions, skips unavailable defaults, and fails if none remain. Auto checks the bundled C++ interpreter once per process. If it cannot initialize, Auto skips C++ even in an explicit list, without changing your settings. Run `freehands code_mode check cpp` for diagnostics. Restore the bundled `clang_resources` directory if it is missing, then restart. Other providers in an explicit list must be available. **Apply** in settings updates the current Auto session between turns unless a launch list pins it. To reload an externally edited list, run `/code auto`. A failed provider check leaves the current notebooks intact.

Each live interpreter starts on first use. The model can request full provider instructions with `action: "help"` without executing code. All languages share one read limit and one speculative worker budget. Stateful calls run in order. Managed jobs stop at the end of the turn.

## What stays in the notebook?

- **Between turns:** Variables and functions stay live. Managed jobs stop. The agent gets a notice when you run a cell, not its output. Mention any new variable by name in chat.
- **After Pop (where supported):** The interpreter restores the bindings from before the last successful cell. It does not undo file writes, object mutations or process effects.
- **After a [context edit](getting-started.md#remove-one-tool-result):** Only the model's working transcript changes. The notebook and chat history stay intact.
- **After a restart or mode switch:** Recorded cells remain, but Freehands does not replay them. A timeout or interruption can also reset the interpreter.

[Peers](peering.md) share files, not variables. A cell you run in a peered session reserves the whole checkout, even for a read.

## Execution and settings

The agent uses `eval` for live bindings and [declared edits](peering.md#write-intent-starts-with-the-model). Independent `inspect` calls run in fresh workers without those bindings. They can run concurrently and return results in order. The first inspection starts cold. When a model response ends in unreserved inspections for providers with `prewarm_inspect` enabled (C++, OCaml, JavaScript and Starlark), Freehands prepares replacements while waiting for the next response. The pool follows the latest batch size, capped by the configured read limit and four idle or starting inspectors across all sessions in the process. Each worker handles one call. A response without eligible final inspections retires unused workers, as does ending the turn. Read-only intent is not enforced by the OS. In modes that support them, `stack` lists successful notebook cells and `pop` restores the previous bindings. See [protocol benchmarks](code-mode-protocol.md#protocol-benchmarks) for cold vs. prewarmed timings.

Terminal and desktop sessions check `--tool`, `FREEHANDS_TOOL`, the saved session mode, [settings](getting-started.md#settings) and finally auto, in that order. To default to JavaScript and limit concurrent inspections to two instead of four:

```json
{"tool": "javascript", "parallel_reads": 2}
```

Providers with syntax checking receive unsent drafts in a separate local worker, not in a model request.

## C++ managed jobs

In solo `freehands --tool cpp exec`, the agent can overlap a build with other work in the same turn:

```cpp
// Start in a live eval without edits. The optional timeout defaults to 120 seconds.
auto build = fh::spawn({"cargo", "test"}, 600);
// In a later cell, after independent work:
auto result = fh::wait(build);
std::cout << result.code << ": " << result.output;
```

`fh::poll(build)` checks completion without blocking. `fh::wait` returns the exit code and combined output preview; `fh::cancel(build)` stops the job instead. Both consume the handle. Up to eight jobs may be outstanding. The host stops them on turn completion, cancellation or notebook reset.

Use `fh::run` in `inspect` and [peered sessions](peering.md), including the terminal and desktop, which join the workspace automatically. A job must not outlive a peer reservation.

## JavaScript and Starlark reference

Both modes provide these helpers. See the [JavaScript](../code_modes/javascript/prompt.txt) and [Starlark](../code_modes/starlark/prompt.txt) instructions for examples.

| Task | Helpers |
|---|---|
| Read and write UTF-8 | `read(path)`, `read_lines(path, start, count)` (1-based), `read_many(paths)`, `write(path, text)` |
| Edit text | `count_matches(text, pattern)` counts non-overlapping matches. `replace_once(text, pattern, replacement)` requires exactly one match, including overlaps. |
| Run a program | `run(program, args)` takes literal arguments. It returns `{code, stdout, stderr}` in JavaScript and a tuple in Starlark. Use a shell for shell syntax. |
| Run independent commands | `parallel` prints results in order, up to eight commands at a time. `parallel_capture` returns exit codes and combined output. |
| Manage jobs | In unpeered `eval` cells without declared edits, use `spawn`, `poll`, `wait` and `cancel`. Collect jobs before the turn ends. |

JavaScript and Starlark fall back to [freehands rg](ocaml.md#batch-file-discovery) if `rg` is missing.

**JavaScript** runs in V8, not Node.js or a browser. Use `print`, `console.log` or the final expression for output. Helpers are synchronous. Promises must settle through microtasks; a pending promise resets the notebook. Unhandled rejections fail the cell.

**Starlark** supports comprehensions and top-level loops, but not imports, `while` or exception handling. Use `print` or the final expression for output. Rebind a saved list with `xs = xs + [item]`.

<details>
<summary>JavaScript checkpoints and resource limits</summary>

`eval` saves top-level declarations, including functions and classes. A later declaration can shadow a name. Closures see their original lexical bindings. `stack` lists successful cells. `pop` restores the previous bindings, including reassigned top-level `let` variables, without replay. A normal cell failure also restores these bindings. Neither operation reverses mutations to objects, private closure state, globals, files or processes.

The worker limits cell output and foreground command streams to 4 MiB each, file reads and combined `parallel_capture` output to 16 MiB, and history to 2,048 cells, 4,096 saved declarations and 512 visible names. The V8 heap budget is 256 MiB. Fixed ArrayBuffers share a 128 MiB budget; resizable buffers are limited to 128 MiB each. These are not process-wide memory limits. Heap exhaustion, timeout or cancellation can reset the live worker.

</details>
