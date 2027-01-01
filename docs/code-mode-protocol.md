# Pluggable code mode protocol

A provider consists of a worker executable and a `plugin.toml` manifest. Freehands builds the model's tool schema from the manifest and runs the worker as a separate process. Bundled and third-party providers use the same protocol.

To use an installed language, see [Code modes](code-modes.md).

`auto` is reserved for [host selection](code-modes.md#auto-mode), not a provider ID. Auto handles `help` in the host; it does not send a new action to workers. User-installed providers participate only when explicitly listed in `auto_providers`.

## Architecture

The host owns scheduling, timeouts, process cleanup and the **Code** view; each worker owns language semantics, bindings and model instructions.

```mermaid
flowchart LR
    Agent[Model tool call] --> Host[Freehands host]
    UI[Code view] <--> Host
    Manifest[plugin.toml] -->|Capabilities and editor metadata| Host
    Host <-->|Framed JSON over pipes| Worker[Selected worker]
    Host <-->|Prompt, inspect or draft check| Temp[Disposable worker]
    Worker -->|Program output| File[Cell output file]
    File --> Host
    Worker <-->|Optional job requests| Host
    Host --> Jobs[Supervised background jobs]
```

## Register a provider

**Workers run as your user without a sandbox.** Review their code, dependencies and model instructions. Keep them outside projects the agent edits.

See [Optional code modes, provider registry & mise](optional-code-modes-mise.md) for registry locations, discovery precedence, installing shipped optional providers ([Python](../code_modes/optional/python/README.md), [Babashka](../code_modes/optional/babashka/README.md) and [nbb](../code_modes/optional/nbb/README.md)), and registering custom providers via drop-in folders or `freehands code_mode add`.

For a complete example, see the [Python](../code_modes/optional/python/README.md) worker. Run `freehands code_mode install python` followed by `freehands code_mode check python` to verify its handshake.

## Author a provider with mise

If a third-party provider needs an external runtime, ship `mise.toml` and `mise.lock` next to `plugin.toml` and reference each executable with `{tool:NAME}` (using the **binary name**, e.g. `{tool:bb}` for `babashka`). Users install [mise](https://mise.jdx.dev/) on `PATH`; Freehands never ships mise or runs it without explicit approval.

For example, to package a Python script with mise:

```toml
# plugin.toml
command = "{tool:python}"
args = ["-I", "-u", "{plugin}/worker.py"]
```

```toml
# mise.toml
[tools]
python = "3.13"
```

Generate the lockfile in the provider directory and distribute `mise.lock` (plus any `.mise/locks/` files) alongside both manifests:

```sh
mise lock --platform linux-x64,macos-arm64,windows-x64
```

**Rules and constraints:**
- `{tool:NAME}` must be the entire `command` or a separate `args` element—never interpolated into shell source. Pass resolved paths to a launcher as positional arguments:
  ```toml
  command = "/bin/sh"
  args = ["-c", 'exec "$0" "$1" 3<&0 4>&1 </dev/null >/dev/null', "{tool:bb}", "{plugin}/worker.clj"]
  ```
- On Windows, the shipped Babashka provider packages `bb-launcher.exe` beside `plugin.toml` (`command = "bb-launcher"`, `args = ["{tool:bb}", "{plugin}/worker.clj"]`). The shipped nbb provider locks `node` and `npm:nbb` together (`command = "{tool:node}"`, `args = ["{plugin}/worker.mjs", "{tool:nbb}"]`).
- Freehands runs `mise install --locked` (with `MISE_LOCKED_REQUIRE_CHECKSUM=1`, `MISE_NO_HOOKS=1`, `MISE_NO_ENV=1`, and isolated config ceiling), resolves each `{tool:NAME}` with `mise which`, and checks the worker in a temporary staging home before writing `$FREEHANDS_HOME/code_modes/NAME.toml`.
- No mise shell or `[env]` is activated. With `python_requirements = true`, the install also creates a fresh virtual environment under `$FREEHANDS_HOME/runtimes/`. The resolved interpreter's pip installs wheels from the provider's `requirements.txt` with `--no-deps --only-binary=:all: --require-hashes`. Lock all transitive dependencies. Review this file before approving installation. The saved command points directly to the virtual environment. Normal startup, Auto and cell execution never run mise or pip.

**Testing the install prompts from a Freehands checkout:** Run the repository skill `/reset-mise-installs` (`babashka`, `nbb`, or `both`; append `preview` for a dry run). See the [skill instructions](../.agents/skills/reset-mise-installs/SKILL.md) for cold-cache testing.

## Manifest

This minimal manifest declares persistence, binding previews and syntax checks. It does not implement `inspect`, `stack`, `pop` or managed jobs.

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

[Manifest validation](../src/shell/plugin.rs) rejects unknown fields. Only `name`, `protocol` and `command` are required.

| Field | Rules |
|---|---|
| `name` | Match the registration ID. Use 1-64 lowercase ASCII letters, digits, `-` or `_`. Bundled IDs take precedence. |
| `protocol` | Set to `1`. |
| `command` | Absolute path or path relative to the manifest. Freehands does not search `PATH` for the worker. Installation with mise can resolve a whole `{tool:NAME}` placeholder. |
| `python_requirements` | Install locked wheels into a private virtual environment on approval. Requires `command = "{tool:python}"`. Defaults to false. |
| `args` | Separate arguments, not a shell command. `{plugin}` expands to the manifest directory. Installation with mise can resolve a separate `{tool:NAME}` argument. The evaluation working directory is the workspace. |
| `label`, `description` | Display name and model-facing tool summary. A label allows up to 64 bytes with no control characters. |
| `auto_description` | Optional tool summary for auto mode (1-1,024 bytes, not blank). Describe when to choose the provider and give a short example. Defaults to the usual tool description. The editor example is not sent to the model. |
| `prewarm_inspect` | Opt in to speculative initialization for slow inspectors (default false). Initialization must be side-effect free and must not cache workspace contents. After a response ending in unreserved inspections, the host prepares up to that many workers, subject to the read limit and a process-wide budget of four. Each runs at most one inspection. Startup failure disables speculation for the rest of the turn, not on-demand execution. |
| `startup_timeout_s` | Execution worker handshake timeout in seconds. Default 10, clamped to 1–60. Does not extend the prompt or draft-check deadlines. |
| `table_cache` | Set to `true` for a persistent provider that accepts a host-managed `table_path` on live `eval` requests. Defaults to false. |
| `turn_scoped` | Reuse the worker for unpeered evaluations within one turn. Defaults to false. Requires a nonpersistent provider. |
| `command_description` | Opt into the compact command schema for solo `exec`. Requires a nonpersistent provider with no terminator. |
| `terminator` | Required suffix for submitted source, such as `;;` in OCaml. |
| `priority` | 0-255, default 0. Only bundled modes participate in automatic selection. |
| `[editor]` | `extension`, `example` and `keywords` allow 32, 1,024 and 16,384 bytes respectively. See [draft checks](#editor-and-draft-checks). |
| `[capabilities]` | Optional flags. The worker must confirm them during the [handshake](#handshake). |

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

Persistent workers repeat the loop across turns. Command providers may repeat it within one unpeered turn. Inspections and draft checks always use disposable workers.

### Framing

The [Rust types and framing helpers](../code_modes/protocol/src/lib.rs) and [Python native extension](../code_modes/optional/python/native.rs) implement this contract. Use binary stdin and stdout. Each frame has a **four-byte unsigned big-endian byte length**, then exactly that many bytes of UTF-8 JSON, with no delimiter. Flush each frame. Maximum body: 16 MiB from host, 2,000,000 bytes from worker. Reserve stdout exclusively for frames. Do not let evaluated programs or their descendants inherit either control pipe. EOF between messages means shutdown. The host may terminate a worker without notice.

Examples below show the JSON bodies in transmission order, one per line for readability. **Do not send line breaks as frame delimiters.** Each exchange starts with the host unless noted otherwise.

### Startup prompt

Freehands requests the language prompt once per selected provider per process, before using it in a model request. This is a separate first-frame exchange in a disposable, supervised worker, not a cell or a request on the live interpreter:

```jsonl
{"type":"prompt","protocol":1}
{"type":"prompt","protocol":1,"name":"python","instructions":"Evaluate Python in a persistent interpreter. Use print for output."}
```

Return nonblank `instructions`. Workers with `managed_jobs` may also return a `jobs` string. The host appends that section only for unpeered sessions. Limit both strings together to 16 KiB. The host verifies the name and version and caches the result in memory for this launch. The prompt exchange must finish within ten seconds. `code_mode check` runs this prompt exchange along with the `initialize` handshake (and an empty-draft `check` when `diagnostics` is declared); listing modes and viewing saved cells do not run plugins.

### Handshake

Each execution worker starts with this exchange:

```jsonl
{"type":"initialize","protocol":1}
{"type":"ready","protocol":1,"name":"python","capabilities":{"persistent":true,"bindings":true,"diagnostics":true}}
```

The host uses the manifest to build a schema before any code runs. Each new worker must confirm the same name, version and capability flags within the [manifest's startup timeout](#manifest). A Windows worker behind a launcher should include its own numeric `pid` in `ready`. The host verifies job membership before evaluation and keeps both processes under supervision. Missing flags default to false. All workers support `eval`.

| Flag | Contract |
|---|---|
| `persistent` | Reuse one live worker per session, enabling the collaborative notebook model (shared cell worksheet, persistent state across turns, and optional `bindings`/`stack`/`pop`). Otherwise start a new worker for each call unless `turn_scoped` opts into turn-scoped reuse. |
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

```jsonl
{"type":"check","code":"x = )"}
{"type":"diagnostics","errors":[{"start":4,"end":5,"message":"Unexpected ')'"}]}
```

Parse only. Do not evaluate, request jobs, or access the live notebook. Send `errors: []` for valid syntax. Return at most 64 errors, with half-open UTF-8 byte offsets into the draft and a nonempty message of at most 4096 bytes. Checks are advisory; edits cancel stale requests. Plugins are trusted native processes, not sandboxed.

### Evaluation

The host translates the model's `{action, code}` arguments into an `execute` frame. The worker writes output to the specified file and replies with `completed`:

```jsonl
{"type":"execute","action":"eval","code":"x = 42","description":"Define x","output":"/absolute/session/outputs/cell.txt","env":[]}
{"type":"completed","status":0,"depth":1,"bindings":[["Values","x","int"]]}
```

Actions: `eval`, `inspect`, `stack`, `pop`. The last two have empty code. `env` contains `[key,value]` pairs for this call only. Restore the environment and working directory afterwards. Write combined output to the supplied file, truncate it even for empty output and flush before replying. Do not put evaluation output in a control frame. The host manages edit declarations and deadlines.

An optional `launches` array in `completed` can identify foreground helpers that exit between resource samples. Each entry has a numeric `pid`, a `program` string and a display-only `command` string. Send at most 64 entries, with at most 1,024 bytes for the program and 2,048 bytes for the command. Omit environment variables and sensitive arguments. The host never uses reported PIDs for process control. These hints do not affect the model result.

With `FREEHANDS_FS_ACTIVITY=1`, a worker can include a display-only `writes` object in `completed`. Report successful file-write helpers, even if the cell later fails, then clear the list. Omit it when disabled or empty. Use up to 32 absolute UTF-8 paths (4,096 bytes each); set `truncated` if any reports were lost. Never send contents. This optional v1 extension does not confer permission or claim a path for Undo. See [filesystem activity](filesystem-activity.md).

```json
{"type":"completed","status":0,"writes":{"paths":["/home/me/example"],"truncated":false}}
```

A successful live evaluation can also include a `table` in `completed`, for example `{"columns":["n","note"],"rows":[["42",null]],"total_rows":1,"total_columns":2}`. This optional worksheet preview does not replace the text output file. Use 1–64 column names, at most 50 equal-width rows of strings or JSON nulls, and at most 65,536 UTF-8 bytes of names and values combined. Totals describe the full result before clipping. Omit `table` for plain output. Optional `numeric` flags and `widths` (maximum retained value widths in terminal cells) correspond to columns. For live evaluations with `table_cache = true` the host can supply a temporary `table_path` in `execute`. The worker can write up to 16 MiB and 500,000 fields there as newline-delimited JSON row arrays, reporting the number of complete rows as `cached_rows`. If no path is supplied, omit `cached_rows` or set it to zero. The cache starts at row one and is not part of the transcript.

Return `status` zero on success, nonzero on evaluation failure. `depth` is the number of successful evaluations still on the stack (required for `stack` or `pop`; otherwise the host counts successful cells). Return at most 512 `[group,name,detail]` rows; groups are `Values`, `Functions`, `Modules`, `Types`. Limit names to 1,024 UTF-8 bytes and details to 4,096 bytes, within the overall frame limit. Omit `bindings` if unsupported. Do not serialize whole objects or invoke user printers when generating previews.

A fatal worker error is `{"type":"error","message":"..."}`. An invalid frame, lost worker or timeout discards the affected worker. Freehands never replays the cell. Stop all foreground helpers before completion. On Unix, if a census finds survivors the host can send `{"type":"drain"}`. Reap them and reply `{"type":"drained"}`; otherwise report a fatal error. The host verifies cleanup again and can discard the worker.

### Command providers

Solo `exec` uses a shorter prompt. Providers with `command_description` (such as Bash) expose `command` and optional `timeout_s`. The host sends `command` as `code` with `action: "eval"`. Notebooks and peered calls retain `action` and `code`.

All `exec` calls omit the model-facing `description` argument, including `--peer`. The worker protocol is unchanged. Freehands leaves `strict` unset on Responses tools and validates arguments locally. For `stack` and `pop`, `code` may be omitted or empty. Reads can use `editing: []` when the field is present.

Bash sets `turn_scoped = true` but starts a fresh shell for each command. Unpeered `eval` calls without declared edits share a supervisor so redirected background jobs survive between calls. Cancellation, a timeout or the end of the turn stops them. Peered calls and inspections drain descendants before returning.

### Managed jobs

Only advertise `managed_jobs` if your worker supports these exchanges. The host rejects `spawn` during inspections, in cells with declared edits and in peered sessions.

During an evaluation the worker can send a job request **instead of** a completion, wait for a `job_result`, then continue the cell. Here the **worker sends first**:

```jsonl
{"type":"job","request":{"op":"spawn","program":"git","args":["status"],"timeout_s":30}}
{"type":"job_result","result":1}
{"type":"job","request":{"op":"await","id":1}}
{"type":"job_result","result":{"code":0,"output":"..."}}
```

`spawn` returns an integer ID. `poll` with `id` returns a boolean, `await` collects the result, `cancel` stops and collects it and returns null. Errors have `result` equal to `{"error":"..."}`. Use 1 to 86,400 seconds and at most eight outstanding jobs. These jobs belong to the host, not the worker's foreground process group. A notebook reset, interruption or turn end stops uncollected jobs.

## Test a new worker

1. Run `freehands code_mode list` to catch missing executables, invalid IDs and manifest errors without executing the plugin.
2. Run `freehands code_mode check NAME` to verify the prompt, handshake and, if advertised, diagnostics on an empty draft. This does not test evaluation.
3. For a persistent provider, open `freehands --tool NAME` in a disposable project. Run two cells in **Code**: define a value, then print it. Check that the second cell sees the value and that evaluation output does not corrupt the control stream.
4. Test invalid source and an interrupted cell. Distinguish an ordinary evaluation failure from a lost worker. Never rely on replay to recover state.

For host-side regression coverage, see the [plugin integration tests](../tests/protocol/notebook/plugins.rs). To measure a worker independently of the model, add a benchmark fixture as described below.

## Protocol benchmarks

### Wire-protocol latency and throughput

Freehands **v0.2.0** (`7a50ccc`, `-c opt`) on Linux x86-64, Intel Core i9-12900H. All eight workers ran on the same machine. [Blood](../code_modes/blood/README.md) is bundled; [Python](../code_modes/optional/python/README.md) used the optional managed CPython 3.13.18 environment.

| Mode | Startup (`initialize`) | Warm `eval` | Prewarmed `inspect` | Cold `inspect` | Warm 64 KiB `read` | Warm `eval` throughput |
|---|---:|---:|---:|---:|---:|---:|
| Starlark | 3.10 ms | 52.8 µs | 238 µs | 3.85 ms | 87.5 µs | 38,696/s |
| JavaScript | 6.61 ms | 67.9 µs | 1.99 ms | 8.81 ms | 105 µs | 16,435/s |
| SQL | 15.7 ms | 290 µs | — | 16.1 ms | 464 µs | 3,770/s |
| Python | 29.8 ms | 297 µs | — | 30.4 ms | 294 µs | 7,771/s |
| Blood | 25.2 ms | 843 µs | — | 26.6 ms | 1.04 ms | 1,250/s |
| OCaml | 143 ms | 1.20 ms | 953 µs | 140 ms | 1.24 ms | 1,640/s |
| C++ | 295 ms | 4.53 ms | 4.90 ms | 318 ms | 51.6 ms | 700/s |
| Bash | 0.440 ms | 30.6 ms | — | 30.6 ms | 29.3 ms | 35.8/s |

- Latencies are Criterion medians. Startup covers process launch through `initialize`. Warm `eval` times arithmetic after initialization. The read workload returns the length of a 64 KiB text file. Python does not import NumPy or Polars for these operations. Bash launches a fresh shell even after its supervisor starts.
- Cold `inspect` includes launch and initialization. Prewarmed `inspect` times only the request on a fresh, already initialized worker. A dash means the provider does not opt into the host pool.
- Throughput is the median of five closed-loop batches of 32 verified evaluations on one initialized worker. It is measured independently of latency.

### Earlier Windows measurements

The following wire and host pool results used `-c opt` workers on Windows x64 (Intel Core i9-14900K). That run predates Blood and Python. SQL used the same 64 KiB file workload.

| Mode | Startup (`initialize`) | Warm `eval` | Prewarmed `inspect` | Cold `inspect` | Warm 64 KiB `read` | Warm `eval` throughput |
|---|---:|---:|---:|---:|---:|---:|
| **Starlark** | 5.40 ms | **208 µs** | **409 µs** | 5.85 ms | 322 µs | 1,078/s |
| **JavaScript (V8)** | 7.12 ms | **265 µs** | 1.82 ms | 9.02 ms | 378 µs | 1,090/s |
| **OCaml** | 140 ms | **929 µs** | 960 µs | 146 ms | 1.25 ms | 261/s |
| **SQL** | 23.4 ms | **14.6 ms** | — | 28.2 ms | 15.1 ms | — |
| **C++ (Clang ORC JIT)** | 403 ms | **15.0 ms** | 13.5 ms | 414 ms | 52.2 ms | 64.9/s |
| **Bash (Git Bash)** | 2.99 ms | 20.7 ms | — | 23.2 ms | 31.9 ms | 48.3/s |

- SQL and Bash do not enable `prewarm_inspect`; Bash starts a fresh shell for each command (20.0 ms on an already-initialized supervisor).
- Additional wire medians: `prompt_cold` is 3.0–6.6 ms across modes except OCaml (49.9 ms); draft `check` (warm / cold) is 70 µs / 5.39 ms (Starlark), 2.84 ms / 7.51 ms (JavaScript), 78 µs / 51.8 ms (OCaml), and 25.7 ms cold (SQL).
- 4-client cold `inspect` closed-loop throughput: Starlark 444/s, JavaScript 280/s, Bash 143/s, OCaml 27.0/s, C++ 9.03/s.

### Host inspector pool (`prewarm_inspect`)

Paired end-to-end host runner benchmarks (`parallel_reads = 4`, median active execution time across 5 trials; prewarm setup overlaps with model inference):

| Mode | `single` (cold → pooled) | `parallel4` (cold → pooled) | `repeat4` 3×4 waves (cold → pooled) | `burst8` (cold → pooled) |
|---|---:|---:|---:|---:|
| **C++** | 452.5 ms → **20.5 ms** (22.0×) | 456.0 ms → **22.5 ms** (20.3×) | 1391.0 ms → **67.7 ms** (20.5×) | 928.1 ms → **477.4 ms** (1.9×) |
| **OCaml** | 154.4 ms → **5.8 ms** (26.6×) | 168.7 ms → **7.0 ms** (24.0×) | 484.3 ms → **21.7 ms** (22.3×) | 312.9 ms → **163.0 ms** (1.9×) |
| **JavaScript** | 21.3 ms → **3.9 ms** (5.4×) | 26.0 ms → **5.4 ms** (4.8×) | 83.5 ms → **16.5 ms** (5.1×) | 48.7 ms → **31.3 ms** (1.6×) |
| **Starlark** | 15.2 ms → **1.7 ms** (8.7×) | 21.6 ms → **3.3 ms** (6.6×) | 63.0 ms → **10.3 ms** (6.1×) | 40.4 ms → **25.9 ms** (1.6×) |

`burst8` exceeds the process-wide pool cap of four workers, so four inspections hit the pool and four spawn on demand.

### Reproduce locally

Run Criterion latency, batch throughput and host inspector-pool benchmarks against optimized builds ([Bazel setup](../bazel/README.md)):

```sh
bazel build -c opt //:freehands
bazel run -c opt //tools/worker_bench:protocol -- --bench
bazel run -c opt //tools/worker_bench:protocol -- --throughput
bazel run -c opt //tools/worker_bench:inspectors -- --bench
```

Replace `--bench` with `--test` for a quick correctness pass. When running `//tools/worker_bench:protocol` directly against `freehands_ocaml`, set `FREEHANDS_SESSION` to a writable temporary directory. The [protocol runner](../tools/worker_bench/benches/protocol.rs) reads each provider's `benchmarks.json` (see [Starlark's fixture](../code_modes/starlark/benchmarks.json)) and looks for `freehands_NAME` in `bazel-bin/src/bin` (override with `FREEHANDS_BENCH_DIRS`, separated by `;` on Windows or `:` on Unix). For task-level agent results, see [Benchmark results](benchmarks.md).

<details>
<summary>Include SQL and optional Python in the Linux wire benchmarks</summary>

The runner discovers top-level provider fixtures and expects one executable per mode. To reproduce the eight rows above, run the following from the source root with `RELEASE` pointing to an extracted Linux release and [mise](optional-code-modes-mise.md) on your path. This stages the two extra fixtures and a Python launcher in a temporary directory. Python setup is outside the timers.

```bash
bazel build -c opt //tools/worker_bench:protocol
(
  set -eu
  release=$(realpath "${RELEASE:?Set RELEASE to the extracted release directory}")
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  export FREEHANDS_HOME="$tmp/home" FREEHANDS_SESSION="$tmp/session"
  export FREEHANDS_EXE="$release/freehands" FREEHANDS_BENCH_DIRS="$release:$tmp"
  export BUILD_WORKSPACE_DIRECTORY="$tmp" CRITERION_HOME="$PWD/target/criterion"
  mkdir -p "$FREEHANDS_SESSION" "$tmp/code_modes/"{sql,python}
  "$FREEHANDS_EXE" code_mode install python --yes
  for mode in bash blood cpp javascript ocaml starlark; do
    ln -s "$PWD/code_modes/$mode" "$tmp/code_modes/$mode"
  done
  cat > "$tmp/code_modes/sql/benchmarks.json" <<'JSON'
{"eval":"SELECT 10000 + @ AS n", "read":"SELECT length(content) AS n FROM read_text('fixture.txt')"}
JSON
  cat > "$tmp/code_modes/python/benchmarks.json" <<'JSON'
{"eval":"10000 + @", "read":"len(read(\"fixture.txt\"))"}
JSON
  export PYTHON_WORKER="$release/optional_code_modes/python/worker.py"
  cat > "$tmp/freehands_python" <<'SH'
#!/bin/sh
exec "$FREEHANDS_HOME"/runtimes/python-*/bin/python -I -B -u -X utf8 "$PYTHON_WORKER"
SH
  chmod +x "$tmp/freehands_python"
  runner=bazel-bin/tools/worker_bench/protocol
  "$runner" --bench '/(eval|read|startup|inspect|inspect_cold)$'
  "$runner" --throughput
)
```

Read the latency medians from `target/criterion/<mode>/<operation>/new/estimates.json` (`median.point_estimate`, in nanoseconds), not the central estimate printed by Criterion. Throughput is reported separately by the runner.

</details>
