# A Visual Guide to Freehands

> This walkthrough illustrates the original Rust host. The [Blood host](../blood/README.md) now builds by default with the same session and worker protocols, seven bundled workers and three optional providers. See [evals/host-benchmarks.md](../evals/host-benchmarks.md) and [tools/viewport-probe/README.md](../tools/viewport-probe/README.md) for host comparisons.

Put the same frontier reasoning model inside two different agent harnesses and you get two completely different agents. The model weights stay stateless—it is the harness around the model that decides how context is shaped, how tools execute, how processes are cleaned up, and whether multiple agents can work in the same checkout without stepping on each other.

The original Freehands is a **native Rust coding agent harness** built around three ideas that push against conventional JSON-tool harnesses:

1. **[Code modes](code-modes.md)** let the agent run code in seven bundled runtimes (Blood, C++, JavaScript, OCaml, SQL, Starlark and Bash) and optional providers such as Python. All use the same framed protocol.
2. **Self-managed, collaborative context (SELF)** where `transcript.json` is editable on disk by both the model and you—protected by atomic crash recovery, automatic HTTP 400/422 rollback, and private bare-Git undo snapshots.
3. **Lock-free shared-memory peering (`iceoryx2` + `rkyv`)** so concurrent sessions coordinate overlapping edits in one working tree without spawning Git worktrees.

![Four frontends share a Rust harness with seven bundled code modes, optional Python, SELF context and shared-memory peering](images/visual-guide/01-overview-card.png)

The bundled workers run without a separate Node.js or Python installation, a host C++ compiler or an OCaml SDK. [Optional modes](optional-code-modes-mise.md) install their own locked runtimes through mise on approval.

Let's walk through the entire architecture from the top-level loop all the way down to OS job objects, LLVM ORC JIT memory mappers, and shared-memory blackboards.

---

## Why Persistent Code Modes Beat JSON Tool Ping-Pong

Most coding harnesses give the model 12 to 50 fixed JSON tools (`glob`, `grep`, `read`, `edit`, `bash`, ...). Every search, filter, and edit forces another full LLM round-trip, and every intermediate JSON payload accumulates in the context window.

Freehands keeps the core SELF prompt tiny (**~0.7k tokens** across [`prompt.txt`](../src/agent/request/prompt.txt), [`guidance.txt`](../src/agent/request/guidance.txt), and [`auto.txt`](../src/agent/request/auto.txt)) and gives the model real language runtimes instead. In **Auto mode** (the default), the model sees only compact one-line summaries per language and can fetch any mode's full manual on demand with `action: "help"`—keeping ~3.3k tokens of language reference out of Turn 1 until needed.

![Comparing a four-turn traditional JSON tool loop against a single persistent Freehands OCaml cell with live bindings and on-demand help](images/visual-guide/02-traditional-vs-freehands.png)

Because persistent runtimes (`persistent = true`) stay resident in memory across turns:
- The model chains search, parsing, transformation, and editing inside **one cell** and prints only the concise result back to context.
- Intermediate data, parsed tables and helper functions stay in worker memory. Run a cell against the same variables from the [default inline notebook](code-modes.md#inline-notebook) or the `/code` worksheet without a model call.

---

## Part 1: The Agent Loop, Transport & Live Steering

At the heart of Freehands sits a single-owner Rust engine: `Agent<R = shell::Local>` in [`src/agent/mod.rs`](../src/agent/mod.rs). Every frontend—TUI, Desktop GUI, headless `exec`, and ACP—drives this exact loop through a lightweight [`Control`](../src/agent/control.rs) handle carrying a steering `Inbox`, a `CancellationToken`, a workspace snapshot watch channel, and an event `Delivery` sink.

### Inside `Agent::run`

When a user turn begins (`Agent::turn_with_images`), Freehands acquires `session.fork_boundary()`, updates its peering phase to `"running"`, derives a turn-scoped child `CancellationToken` (with a `drop_guard()` so background jobs can never outlive the turn), and enters the five-stage step loop:

![Inside Agent::run: the five-stage turn loop from ModelInput construction through Responses API streaming, pending.json checkpointing, tool waves, and atomic session save](images/visual-guide/03-agent-loop.png)

1. **Prepare & build request ([`src/agent/request/mod.rs`](../src/agent/request/mod.rs)):** Runs proactive local compaction if needed, reloads external edits to `transcript.json` (`session.edits()`) and peer `outbox.md`, refreshes `<environment>` and `<mcp_servers>` in place, captures a peering `Watermark`, and assembles a `Request` flattening [`ModelInput`](../src/session/input.rs).
2. **Stream Responses API ([`src/agent/transport/`](../src/agent/transport/mod.rs)):** Sends requests over **WebSocket** (`response.create`, 16 MiB frame limit, 25 s ping keepalive, up to 1,024 completed IDs per socket) or **HTTP/2 SSE** (32 MiB response budget, 64 KiB chunking with `consume_budget()`, offloading `>= 64 KiB` JSON parsing to `runtime::cpu`). OAuth token refresh runs under a cross-process `$FREEHANDS_HOME/auth.lock` (300 s margin) inside a `TaskTracker` so cancelling a turn never drops a rotated refresh token.
3. **Validate & pre-tool checkpoint ([`src/agent/reply.rs`](../src/agent/reply.rs)):** `validate_batch` rejects duplicate or reused `call_id`s up front, retries empty replies up to 3 times, and writes `pending.json` *before* launching any tool—never mutating `last_good.json` mid-flight.
4. **Execute tool wave ([`src/agent/tools.rs`](../src/agent/tools.rs)):** Runs `Transport::during_tools` concurrently so WebSocket pings stay alive during long builds, attaches a 90 ms debounced [`Live`](../src/agent/live.rs) file watcher for single-command previews, checks peering admission, and captures per-command Git snapshot intervals.
5. **Meter, prewarm & atomic save:** Appends a `[harness] turn N` developer meter, triggers speculative inspector prewarming if the turn ended in unreserved reads, and publishes `last_good.json` **before** `transcript.json` via synced temp files, then deletes `pending.json`.

### SELF Continuation & Live WebSocket Steering

Sending the entire local transcript on every WebSocket step wastes bandwidth when nothing earlier changed. Freehands solves this with **connection-local SELF continuation** ([`src/agent/transport/continuation.rs`](../src/agent/transport/continuation.rs)) and pairs it with **live mid-stream steering** ([`steering.rs`](../src/agent/transport/steering.rs), [`websocket.rs`](../src/agent/transport/websocket.rs)):

![Connection-local SELF continuation using SHA-256 request signatures and prefix anchors, paired with live WebSocket steering via response.steer.pending](images/visual-guide/04-continuation-and-steering.png)

- **SELF continuation (in-memory only):** After a reproducible response (`Cache::Submitted`), `remember()` hashes `(model, effort, continuation_prefix, tools)` into a SHA-256 `signature` and stamps an in-memory `anchor` UUID + `through` item count on `Session`. On the next step on the same socket, if `signature == current` and `anchor` wasn't invalidated by an edit or compaction, `ModelInput::resume()` omits `developer_prefix`/`runner_context` and sends only `items[through..]` with `previous_response_id`. Any socket drop or `previous_response_not_found` transparently triggers a single full-history replay.
- **Live steering (`Ctrl+Enter`, `Cmd+Enter` on macOS, or `Ctrl+G` on legacy terminals) vs. follow-ups (`Enter`):** The composer shows **Next step** until a response can accept a steer. **Steer** sends `ResponsesClientEvent::Steer` on the active WebSocket. If the server replies `response.steer.pending` with `required_input` stubs, Freehands runs *only* those required tools (skipping compaction, peer prep, and reconnects) and resumes with `ModelInput::continue_with` (`results_only = true`) in stub order on the same socket. Normal `Enter` messages wait in `self.followups` until the turn finishes.

---

## Part 2: Self-Managed Context (SELF), Compaction & Undo

In SELF mode (`Mode::Local`, the default), the model owns its working transcript. Freehands strictly separates **what lives on disk**, **what is editable**, and **what goes onto the wire** ([`src/session/input.rs`](../src/session/input.rs), [`store.rs`](../src/session/store.rs), [`pending.rs`](../src/session/pending.rs)).

### On-Disk Session vs. Wire `ModelInput`

![Comparing the on-disk session directory (transcript.json, last_good.json, pending.json, journal.jsonl) against the wire-only ModelInput assembled by LocalItem::serialize](images/visual-guide/05-self-transcript-wire.png)

Every session under `$FREEHANDS_HOME/sessions/<uuid>/` holds an exclusive OS `SessionLock` and maintains three safety invariants:

- **Wire-only prompt boundaries:** `developer_prefix` (the SELF instructions), `runner_context` (ACP MCP instructions), and `peer_context` (the workspace peer digest) are injected only when serializing `ModelInput`. Neither the model nor `/context` edits can overwrite the harness instructions in `transcript.json`.
- **Clean wire serialization (`LocalItem::serialize`):** Strips provider `"id"` fields from `message`, `reasoning`, and `function_call` items, drops `reasoning` items without non-empty `encrypted_content`, and—for Claude models behind a custom Responses proxy—rewrites mid-conversation `developer` roles to `user` on the wire only so proxy bridges don't hoist harness meters into the system prompt and bust prompt caching.
- **Automatic rollback on bad edits:** Before adopting external changes from `transcript.json`, `Session::edits()` saves the last accepted prefix in `Fallback` and validates `ToolPairs`. If the provider rejects the edited transcript with HTTP `400` or `422`, `session.rollback()` restores `Fallback.prefix`, splices recent work, repairs orphan tool pairs, logs `TranscriptRecover`, and retries without losing the turn.

### Local Compaction & Multi-Peer Undo Attribution

Long sessions eventually approach the context limit, and multi-agent checkouts need undo that won't clobber a peer's files. Freehands handles both with deterministic local machinery:

![API-anchored local compaction bar across a 272k context window and private bare Git snapshots attributing edits to Local, Peer, Shared, or External owners](images/visual-guide/06-compaction-and-undo.png)

- **API-anchored compaction ([`src/session/compaction/`](../src/session/compaction/mod.rs), [`src/agent/summary.rs`](../src/agent/summary.rs)):** Anchors token estimates on the last API-measured `input_tokens` (verified by a canonical sorted-key prefix hash) and adds `chars / 4` only for newer items (`4,800` chars per image). When compacting, `Plan::build` pins the leading `developer` item, finds a cut point with zero pending tool calls keeping `~20k` recent tokens verbatim, runs an isolated `Request::summary` (with up to 3 shrinking retries on overflow), archives the original bytes to `outputs/compaction-<uuid>.json`, and commits only if `transcript.json` did not change mid-flight.
- **Private bare-Git undo ([`src/session/undo/`](../src/session/undo/mod.rs)):** Snapshots live in a private bare repository at `$FREEHANDS_HOME/snapshots/<dir>-<sha256>` (never touching your repo's `.git`, with hooks, `fsmonitor`, GPG signing, and custom drivers disabled, and untracked files `> 1 MiB` skipped). Each command records an `Interval { before, after, paths }`. Before restoring, `Evidence::classify_diff` reads sibling sessions' `snapshots.json` and `verified-until.json` to label every file `Owner::Local`, `Owner::Peer(id)`, `Owner::Shared`, or `External`—applying three-way `git merge-file` or staged checkouts only where safe, and compensating in reverse order if any file fails mid-restore.

---

## Part 3: Pluggable Code Mode Protocol v1

Every bundled language—and any third-party interpreter registered via `freehands code_mode add`—speaks the exact same protocol defined in [`code_modes/protocol/src/lib.rs`](../code_modes/protocol/src/lib.rs) and driven by [`src/shell/notebook.rs`](../src/shell/notebook.rs).

### Framing & Message Lifecycle

Workers communicate over binary `stdin`/`stdout` pipes using a **4-byte unsigned big-endian byte length** followed immediately by that many UTF-8 JSON bytes (no delimiter, flushed per frame, one request in flight at a time). Program output **never** rides on the control pipes—the host passes an `output` file path on every `execute` frame, and workers duplicate their control descriptors to non-inherited handles (`CLOEXEC` on Unix, `bInheritHandle = FALSE` on Windows) before redirecting `fd 0/1/2`.

![Code Mode Protocol v1 binary framing (4-byte BE length plus UTF-8 JSON), plugin.toml capabilities, and the four protocol exchanges: Prompt Probe, Handshake, Execute with mid-cell Jobs and Drain, and Draft Check](images/visual-guide/07-protocol-wire-frames.png)

- **Strict manifest validation ([`src/shell/plugin.rs`](../src/shell/plugin.rs)):** `plugin.toml` uses `#[serde(deny_unknown_fields)]`, resolves `command` relative to the manifest directory (never searching `PATH` or the workspace), enforces that `bindings`, `stack`, `pop`, and `managed_jobs` require `persistent = true`, and gives bundled IDs precedence over `$FREEHANDS_HOME/code_modes/`.
- **Mid-cell managed jobs:** During an `execute` call, a worker with `managed_jobs = true` can send `job` frames (`spawn`, `poll`, `await`, `cancel`) to the host *instead of* `completed`, wait synchronously for `job_result`, and resume evaluating the cell.
- **Draft diagnostics:** While you type code in Chat or the `/code` worksheet, the [shared draft checker](../src/bin/freehands/ui/shared/editor/diagnostics.rs) waits 350 ms and launches a disposable `initialize(check_only: true)` worker (`<= 32 KiB` draft, 3 s deadline) so syntax checking never blocks or mutates live notebook bindings.

### Parallel Read Waves & the Speculative `prewarm_inspect` Pool

A single model response often contains multiple tool calls across different languages. [`src/agent/tools.rs`](../src/agent/tools.rs) groups contiguous read-only `inspect` calls (empty `editing`) into **parallel waves** executed with `buffer_unordered(parallel_reads)` (default `4`), while treating `eval`, `stack`, `pop`, or any call with declared `editing` paths as a serial barrier:

![Parallel multi-language inspect waves with attached help calls versus serial barriers, and the speculative prewarm_inspect pool cutting 4-wide C++ and OCaml latency by 20-24x](images/visual-guide/08-waves-and-prewarm-pool.png)

- **Wave rules:** `action: "help"` calls immediately following a tool call attach to that job so they never split an inspect wave or consume a read slot. UI events stream in completion order, but `record()` commits outputs to `journal.jsonl` and `transcript.json` in the model's exact original call order.
- **Speculative prewarming ([`src/shell/notebook/pool.rs`](../src/shell/notebook/pool.rs)):** Because disposable `inspect` workers start fresh (403 ms cold for C++, 140 ms for OCaml), any response ending in unreserved `inspect` calls triggers `Pool::prepare` for providers with `prewarm_inspect = true` (`cpp`, `ocaml`, `javascript`, `starlark`). A process-wide `Semaphore` caps idle/starting workers at **`MAX_IDLE = 4`** across all sessions. Workers spawn and complete their handshake while the LLM thinks; `Pool::take()` hands each ready worker to **at most one** inspection (refusing checkout if a peer write reservation is active), cutting 4-wide active inspection latency from **456.0 ms → 22.5 ms (20.3×)** in C++ and **168.7 ms → 7.0 ms (24.0×)** in OCaml.

---

## Part 4: Where Processes Run — `ProcessWrapper`, Pipes & 3-OS Supervision

Code modes run with your user permissions and without a sandbox—so **leak-free process supervision** is non-negotiable. Every worker, foreground helper command, and background managed job must terminate cleanly on cell timeout, cancellation, or a sudden host crash across Linux, macOS, and Windows.

Freehands builds on `process-wrap 11.1` (`CommandWrap` in [`src/shell/mod.rs`](../src/shell/mod.rs)):
- `isolated_command()` strips `OPENAI_API_KEY` and `FREEHANDS_ACP_BRIDGE` from child environments, nulls stdio, injects `FREEHANDS_EXE`, `FREEHANDS_SESSION`, and cached login toolchain variables ([`login.rs`](../src/shell/notebook/login.rs)), and attaches the peer writer tracker (`writers::Attach`).
- `command()` adds `KillOnDrop`.
- **Managed jobs** (`spawn`, max 8 outstanding per worker, rejected during `inspect`, declared edits, and peering) run in an **independent** OS process tree (`--internal-job` on Unix, separate Job Object on Windows) so intentional background builds don't trigger the worker's post-cell survivor census.

![Process hierarchy and OS containment across Linux (double PR_SET_CHILD_SUBREAPER and /proc census), macOS (kqueue, non-idle stdin retention, and SIGSTOP freeze-and-kill), and Windows (nested Job Objects and 8-step PID census)](images/visual-guide/09-process-hierarchy-os.png)

The three operating systems require three very different containment designs:

| Mechanism | Linux ([`supervisor.rs`](../src/bin/freehands/notebook/supervisor.rs)) | macOS ([`darwin.rs`](../src/bin/freehands/notebook/darwin.rs)) | Windows ([`monitor/windows.rs`](../src/shell/monitor/windows.rs)) |
|---|---|---|---|
| **Spawn wrapper** | Single-threaded `--internal-worker` pre-Tokio with `PR_SET_CHILD_SUBREAPER` + worker `setsid()` + `PR_SET_PDEATHSIG(SIGKILL)` | Single-threaded `--internal-worker` using `kqueue` (`EVFILT_PROC`, `EVFILT_READ`, `EVFILT_SIGNAL`) | Direct suspended spawn with `CREATE_NO_WINDOW`, private `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, plus outer peer `Global\Freehand-writers-*` & `Local\Freehand-command-*` Job Objects |
| **Post-cell survivor census** | Scans `/proc/*/stat` (`sid == leader`) + `/proc/<leader>/task/*/children`; sends `Host::Drain` → `kill(-pid, SIGTERM)` (250 ms) | `proc_listpgrppids` + `proc_listchildpids`; fails immediately if any child detached to another PGID | 8-step `JobObjectBasicProcessIdList` check; exempts **only** exact `<System32>\conhost.exe`; terminates verified handles without reopening by PID |
| **Crash / kill teardown** | `waitid(WNOWAIT)` keeps leader PID pinned against reuse while `kill(-pid, SIGKILL)` + subreaper orphan reap runs to `ECHILD` | Keeps stdin open on non-idle shutdown so children can't reparent to `launchd`; `SIGSTOP`s worker, `SIGKILL`s direct children, drains `KERN_PROC_PGRP` while leader stays pinned | `TerminateJobObject` / Job Object handle close tears down every process in the job; launcher `Ready.pid` is pinned via `IsProcessInJob` + `OwnedHandle` |

---

## Part 5: Inside the Code Mode Backends & Prelude Calls

Every Freehands release bundles seven workers, including [Blood](../code_modes/blood/README.md), alongside `freehands` (packaged by [`tools/distribution/BUILD.bazel`](../tools/distribution/BUILD.bazel) and discovered via `current_exe()` in [`src/shell/plugin.rs`](../src/shell/plugin.rs)). None of them require installing OCaml, Node.js, DuckDB, or a C++ compiler.

![Seven bundled workers and optional Python: runtime, prelude, notebook state and Linux startup and warm evaluation latency](images/visual-guide/10-code-modes.png)

[Protocol benchmarks](code-mode-protocol.md#protocol-benchmarks) detail the Linux measurements above. Earlier Windows timings appear in the individual runtime diagrams.

A key architectural pattern across the modes is **how prelude helpers execute**:
- **Starlark, JavaScript, and C++** share one Rust library (`freehands_code_mode::worker` in [`code_modes/protocol/src/worker.rs`](../code_modes/protocol/src/worker.rs) and [`batch.rs`](../code_modes/protocol/src/worker/batch.rs)) implementing UTF-8 file I/O (16 MiB text limit), exact single-match replacement, 4 MiB pipe capture, `freehands rg` fallback resolution, `parallel`/`parallel_capture` (waves of 8), and the `JobClient` RPC driver—all running **in-process in native Rust**.
- **[Blood](../code_modes/blood/README.md)** runs typed bytecode. The [native Blood worker](native-blood.md) implements text helpers, file I/O and command execution. `read_many` and `fh.parallel_capture` accept native arrays.
- **[Python](../code_modes/optional/python/README.md)** uses a PyO3 extension for shared Rust helpers. NumPy and Polars load on first use, and the notebook can display DataFrames and two-dimensional arrays as tables.
- **OCaml** runs its prelude directly in OCaml bytecode (`Base` + `Shexp_process`) with `notebook_rpc` injected into the toplevel table for managed jobs.
- **SQL** uses DuckDB's native file/table readers (`glob`, `read_csv`, `read_parquet`, `read_json`, `read_text`), and **Bash** prepends [`rg.bash`](../code_modes/protocol/rg.bash) before each fresh shell.

### Deep Dive: Zero-SDK C++20 LLVM ORC JIT & Rust Prelude Bridge

`freehands_cpp` ([`code_modes/cpp/`](../code_modes/cpp/README.md)) is the most intricate worker in the bundle. Rather than shelling out to `clang++` or `clang-repl` per cell, it embeds **Clang/LLVM 23's incremental interpreter** (`clang::IncrementalCompilerBuilder`) directly inside the supervised worker process alongside a statically linked Rust prelude library ([`prelude.rs`](../code_modes/cpp/prelude.rs)):

![Deep dive inside freehands_cpp: bundled -nostdinc clang_resources, Windows MSVC-host to MinGW-cell COFF JITLink bridge, in-process fh_call_pointer Rust prelude bridge, and 64 KiB CellOutput drainer](images/visual-guide/11-cpp-jit-deep-dive.png)

- **Zero host SDK (`-nostdinc`):** [`main.cpp`](../code_modes/cpp/main.cpp) points Clang exclusively at the sibling `clang_resources/` tree (`-resource-dir` + `-isystem`). Windows loads bundled `libc++.dll` and `libunwind.dll` via `LoadLibraryExW(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)`; Linux statically links `libcxx`/`libcxxabi`/`libunwind` with `alwayslink = True` and `-Wl,--export-dynamic` against Zig's glibc 2.36 headers; macOS pairs Zig's Darwin headers with `-Wl,-export_dynamic` so `-c opt`'s `-dead_strip` keeps Clang's JIT value-capture hooks alive.
- **Windows COFF JITLink bridge ([`windows_jit.h`](../code_modes/cpp/windows_jit.h), [`windows_jit_memory.h`](../code_modes/cpp/windows_jit_memory.h), [`mingw_jit.h`](../code_modes/cpp/mingw_jit.h)):** Because `freehands_cpp.exe` is built with MSVC while JIT cells emit MinGW ABI IR (`x86_64-w64-windows-gnu`), `CoffMemoryMapper` reserves a single **1 GiB** `VirtualAlloc` arena and commits 1 MiB slabs sequentially above `__ImageBase` (preserving valid unsigned unwind RVAs and `rel32` offsets). `MinGWImports` binds `__imp_*` / `_ZTI*` / `_ZTV*` data symbols to `libc++.dll` via local `$libcxx` pointer slots, and `prepareMinGWCell` wraps every `llvm.global_ctors` entry in `fh_guard` so C++ exceptions thrown in a cell never escape into MSVC SEH.
- **Direct function-pointer prelude bridge:** At startup, `main.cpp` injects `#define fh_call_pointer <uintptr_t(&fh_call)>ULL` and evaluates [`prelude.inc`](../code_modes/cpp/prelude.inc) once. When JIT code calls `fh::read(...)` or `fh::spawn(...)`, it jumps straight into `extern "C" fh_call` in Rust (`prelude.rs`), passing borrowed `#[repr(C)] Text` slices and receiving output synchronously via `fh_prelude_emit` (so allocations never cross the C++/Rust heap boundary). For managed jobs, `main.cpp` binds `thread_local FILE *jobIn, *jobOut` to the private protocol pipes during `execute()` so `prelude.rs::JobPipe` exchanges `job`/`job_result` frames directly with the host.
- **Output capture & 6 LLVM recovery patches:** [`output.h`](../code_modes/cpp/output.h) captures fd 1/2 through a 64 KiB pipe drained by a background thread (UTF-8-safe 4 MiB cap) and calls JIT `fh_finish_streams()` after each cell. Six LLVM/Clang patches in [`MODULE.bazel`](../MODULE.bazel) discard failed IR modules, unwind implicit template instantiations, and restore member lookup visibility—verified on all three OSes in CI with a continuous **2,048-cell** session in [`smoke.py`](../code_modes/cpp/smoke.py) with every host SDK env var stripped.

### Persistence, Rollback & Table Caching Across OCaml, V8 JS, Starlark & DuckDB

Each of the other persistent runtimes solves state retention and replay-free `pop` in a way native to its engine:

![Four-quadrant architecture of OCaml 5.3 marshaled SDK and Toploop snapshots, V8 JavaScript oxc lexical layers and memory budgets, Starlark frozen-heap checkpoints, and DuckDB Arrow table caching](images/visual-guide/12-ocaml-js-sql-internals.png)

- **OCaml 5.3 ([`code_modes/ocaml/src/`](../code_modes/ocaml/src/notebook.ml)):** A single native C executable (`startup.c` → `caml_startup`) linking the bytecode toplevel and build-time marshaled `.cmi` interfaces (`pack.ml` → `Interfaces.all`, never loading `.cmi` files from disk). `load_library ()` splices `$FREEHANDS_SESSION/session.ml` into `module Session` in the AST *before* PPX and typing. `stack`/`pop` snapshots `!Toploop.toplevel_env` plus runtime `Toploop.getvalue` slots for instant rollback without replay.
- **JavaScript ([`code_modes/javascript/src/`](../code_modes/javascript/src/main.rs)):** Embeds V8 158 (no Node/browser APIs, `WebAssembly` and `SharedArrayBuffer` deleted) + `oxc_parser`. Each cell is rewritten into an `async` closure returning a direct-`eval` lexical layer plus reader/writer closures for every top-level binding; `History::before()` snapshots mutable slots before each cell so failures and `pop` restore reassignments without replay. Hard caps protect the worker: **256 MiB** V8 heap, **128 MiB** custom `ArrayBuffer` allocator, and a **65,536** promise hook limit (any pending promise resets the worker).
- **Starlark ([`code_modes/starlark/src/main.rs`](../code_modes/starlark/src/main.rs)):** Evaluates every cell in `Module::with_temp_heap` seeded from the top `FrozenModule`, freezing and pushing a new `Checkpoint` only on success. Failed cells drop the temp heap; `pop` is a single `Vec::pop()`.
- **SQL / DuckDB ([`code_modes/sql/main.rs`](../code_modes/sql/main.rs)):** `#![forbid(unsafe_code)]` in-memory DuckDB locked to 4 threads, `512 MB` RAM, and `temp_directory = ""` (no disk spill). Streams Arrow batches simultaneously into a wire `TablePreview` (`<= 50` rows × 64 cols, `<= 64 KiB`) and a host-managed NDJSON sidecar (`table_path`, up to **16 MiB / 500,000 fields**) that powers interactive pagination, sorting, and CSV export in **Code** (with host `PAGE_ROWS = 6` backfill when wide rows clip the wire preview).

---

## Part 6: Multi-Agent Peering Without Git Worktrees

Running two agents in one repository usually forces you into Git worktrees—duplicating build caches, virtualenvs, and `target/` directories—or hoping they never edit the same file.

Freehands replaces worktrees with a **lock-free, zero-copy shared-memory coordination protocol** (`PROTOCOL = 2`) built on `iceoryx2` and `rkyv` inside [`src/peer/`](../src/peer/mod.rs). There is no central broker daemon; every session in a checkout is an equal participant scoped to `SHA-256(resolved_cwd)`.

### The `iceoryx2` Shared-Memory Topology

![Lock-free iceoryx2 shared-memory peering topology showing the Roster blackboard, per-peer 8 KiB PeerState blackboards, rkyv FHIO broadcast bus, per-peer RPC, wake channels, crash quiescence tracking, and wire-only peer digests](images/visual-guide/13-peering-shared-memory.png)

Inside `$FREEHANDS_HOME/peers/iox2/`, every workspace scope (`fh/<hash[..8]>`) exposes five lightweight primitives:

1. **Roster Blackboard (`<scope>/roster`):** Fixed `#[repr(C)] Roster` holding up to **16 members**, `epoch`, `revision`, `retired_generations`, and `last_recovery_epoch`. Its single exclusive writer slot acts as a short-lived admission `Gate`—never held across I/O or waits.
2. **Per-Peer State Blackboards (`<scope>/s/<uuid>`, `<= 8 KiB`):** Each peer owns its own `#[repr(C)] PeerState` containing its current `active` path span, a 32-generation ring buffer of recorded `changes`, and a 4,096-byte / 128-span path arena (`evicted_through` tracks ring overflow).
3. **Broadcast Bus (`<scope>/bus`):** 16-byte-aligned pub/sub carrying `FHIO` binary headers + `rkyv` `Envelope`s (`Hello`, `Status`, `Edited`, `Note <= 1 KiB`, `Bye`; capacity 32, max 64 KiB). Sequence gaps trigger automatic RPC repair.
4. **Per-Peer RPC (`<scope>/p/<uuid>`):** Point-to-point `ContextReq`/`ContextRes` channel. Opt-in `peer_share` excerpts (up to 6 recent messages, `<= 8 KiB`) are **never** broadcast on the bus—they are served strictly on explicit RPC (`freehands peer context <id>`).
5. **Wake Channel & Crash Quiescence:** Events wake waiting peers immediately (`<scope>/wake` on Linux/Windows—automatically moved to a short `/tmp/fh-wake` or `%USERPROFILE%\.fh-wake` root if paths exceed 46 bytes—and private `UnixDatagram` sockets on macOS to avoid `umask` mutation). Dead-node auto-cleanup is deliberately **disabled** on the state namespace: a 2 s background sweep confirms a dead peer's child processes have actually exited (via POSIX shm `/fh-w-<cmd_id>` + `/proc`/`kill(-pid, 0)` on Unix, or `Global\Freehand-writers-<sid>` `ActiveProcesses == 0` on Windows), runs `Snapshots::reverify` off-thread, and only then removes the member and advances `last_recovery_epoch`.

### Write-Intent Admission, Waiting & Stale-Write Rejection

Peering coordinates edits **before** a tool touches the filesystem:

![Peering admission flow: observing an immutable Watermark before inference, declaring editing paths, Participant::admit branching into Admit, Wait (up to 5s), or Reject Stale with a 4 KiB overlap diff](images/visual-guide/14-peering-admission-flow.png)

1. **Observe:** Before each model call, `Peering::prepare()` captures an immutable `Watermark` of the current `epoch`, `retired_generations`, and every peer's `generation`, and renders a wire-only `peer_context` digest (`<= 2,000` chars, tagged *untrusted*) containing peer `outbox.md` plans (`<= 1 KiB`), active `editing:` locks, and recent edits.
2. **Declare:** The model attaches `editing: ["src/auth.rs"]` to mutating tool calls (empty `editing` is an unreserved read when advertised). [`paths.rs`](../src/peer/paths.rs) rejects absolute paths, `..`, symlinks, and Windows 8.3 names, normalizes separators to `\0`, deduplicates subtrees, and widens requests exceeding 128 spans or 4 KiB to `"."`.
3. **Admit, wait, or reject stale:** `Participant::admit` briefly acquires the Roster `Gate` and compares `paths` against every peer's `active` reservation and changes since the `Watermark`:
   - **Admit (`Clear` / `Revalidated`):** Publishes `PeerState.active`, signals `CLAIMED`, runs the tool inside the OS writer group, then bumps `generation`, appends `changes[0]`, broadcasts `Edited`, and signals `RELEASED`.
   - **Wait:** If a peer holds an overlapping `active` lock, sleeps on the wake channel (50 ms fallback poll) up to `peer_wait` (default **5 s**, max 60 s).
   - **Reject stale (`OverlappingChange`, `DepartedWriter`, `Recovery`, `HistoryExpired`):** The tool **never runs**. Freehands returns `[conflict]` plus up to **4 KiB** of unified diff from `Live::overlap()` so the model immediately sees what changed and revises its edit.
4. **Safety edge cases:** A human cell run in `/code` claims `"."` (the entire checkout) via `Agent::user_notebook` because REPL cells make no read-only promise; a cancelled `ReservationGuard` hands its OS writer tracker to `freehands-ipc` to wait for OS quiescence before releasing `"."`; and `exec --peer --json --sync` holds open until EOF so departing scripts don't perturb live peers.

---

## Part 7: Four Frontends, One Native Rust Engine

In the default [Blood desktop](../blood/README.md), click **Filter sessions** to focus the sidebar editor. A steady caret appears even before the first keystroke. Click or drag within the text to move the caret or select a range. Escape clears the query first.

![Filter sessions before clicking, focused while empty, with a caret in the middle of a query, and with the query selected](images/blood/filter-focus.png)

The diagrams below describe the Rust reference implementation.

Unlike client-server harnesses that require a background HTTP server or webview, Freehands compiles **all four frontends into one binary** driving the exact same `Agent<R>` + `Session` + `Peering` + `shell::Local` core:

![Four frontends (Console TUI, Native wgpu Desktop GUI with no PTY, Headless exec, and ACP v1 stdio server) sharing the Control interface and core Rust engine](images/visual-guide/15-four-frontends.png)

- **Console TUI (`freehands`, [`ui/tui/`](../src/bin/freehands/ui/tui/mod.rs)):** One session per process over `CrosstermBackend` (UTF-16 `WriteConsoleW` on Windows, SGR mouse and Kitty keyboard disambiguation on Unix), with `TerminalGuard::drop` restoring terminal state cleanly on any exit path.
- **Native Desktop GUI (`freehands --gui`, [`gui/`](../gui/src/lib.rs) + [`ui/gui/`](../src/bin/freehands/ui/gui/mod.rs)):** Built directly on `zgui`, `wgpu`, and `glyphon`—**no PTY, no child UI process, no Electron, no second GPU device**. `Terminal::Native` renders each session into a `ratatui::Buffer` (recycling allocations via `Arc::into_inner`), and the GPU `Pane` paints `Arc<Buffer>` straight onto the window surface. On a scoped thread, a `tokio::task::LocalSet` runs **many concurrent `chat::drive` workers** inside one process—each with its own `Agent`, `SessionLock`, `Peering`, and notebooks—communicating through lock-free `Panel` watch/mpsc channels.
- **Headless `exec` ([`exec.rs`](../src/bin/freehands/exec.rs)):** Defaults to solo mode (compact `Interface::Command` schema for stateless providers, compact meter, no workspace peering) and opts into peering with `--peer` (or `--peer --json --sync` for coordinated scripts and benchmarks). Solo commands take an undo checkpoint immediately before the first executable tool, not for text-only answers, help or malformed calls. Resume the session and use `/undo` to review and revert the turn. `FREEHANDS_NO_SNAPSHOTS=1` disables capture.
- **ACP v1 Stdio Server (`freehands acp`, [`src/acp/`](../src/acp/mod.rs)):** JSON-RPC 2.0 bridge for JetBrains AI Chat and other ACP editors, supporting up to **64** concurrent sessions and 128 in-flight jobs. Its custom `Editor` runner wraps `shell::Local` with an authenticated per-command loopback MCP bridge (up to 64 servers) and streams native ACP diffs directly from the bare snapshot repo.

---

## Complete Anatomy of Freehands

Putting every layer together around the reasoning model gives the complete map of Freehands:

![Complete anatomy of Freehands mapping Frontends, Multi-Agent Peering, SELF Context & Undo, Code Modes v1, and OS Supervision around the central Freehands Harness and Reasoning LLM](images/visual-guide/16-complete-anatomy.png)

Every piece reinforces the others:
- **Persistent code modes** keep intermediate data out of the context window and run in microseconds to low milliseconds.
- **SELF transcripts and private bare-Git undo** give both the model and you surgical control over context and rollback without touching your Git history.
- **OS-native process supervision** guarantees that multi-language execution and background builds never leak orphaned processes on Linux, macOS, or Windows.
- **Lock-free `iceoryx2` peering** lets multiple agents share a single checkout safely—whether in separate terminals, concurrent Desktop GUI tabs, ACP sessions, or `exec --peer` pipelines.

### Where to explore next
- Try it interactively: [Getting started](getting-started.md) and [Code modes](code-modes.md)
- Build your own runtime worker: [Pluggable code mode protocol](code-mode-protocol.md)
- See measured latency and task benchmarks: [Protocol benchmarks](code-mode-protocol.md#protocol-benchmarks) and [Benchmark results](benchmarks.md)
- Dive into specific subsystems: [C++20 JIT README](../code_modes/cpp/README.md), [OCaml guide](ocaml.md), [Peering guide](peering.md), [Desktop GUI](../gui/README.md), and [ACP setup](acp.md)
