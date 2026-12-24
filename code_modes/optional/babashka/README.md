# Babashka (Clojure)

An optional [protocol v1 provider](../../../docs/code-mode-protocol.md) that runs Clojure in a persistent [Babashka](https://babashka.org) interpreter. No JVM is required.

```mermaid
flowchart LR
    Host[Freehands] -->|framed JSON on fds 3/4| Worker[worker.clj]
    Worker -->|check| Edamame[Parse with edamame, no eval]
    Worker -->|eval / inspect| User[Namespace user]
    User -->|*out* and *err*| File[Cell output file]
    Worker -->|status, depth, bindings| Host
```

## Install

Freehands ships the worker, platform launcher configuration and lockfile. With [mise](https://mise.jdx.dev/) on `PATH`, open **Settings**, select `babashka` in `auto_providers`, choose **Apply** and approve installation. Freehands installs the locked `bb` runtime and checks the worker. You don't need to copy files or run `mise use`.

Alternatively, install and start a Babashka-only session from the CLI:

```sh
freehands code_mode install babashka
freehands --tool babashka
```

## Launchers

On Linux and macOS, `/bin/sh` receives the resolved interpreter and worker paths as separate arguments. It moves the control pipes to fds 3 and 4 and replaces stdin and stdout with `/dev/null` before it execs `bb`. Programs started by cells do not inherit the protocol pipes.

### Windows (experimental)

Bazel packages `plugin.windows.toml` as `plugin.toml` alongside `bb-launcher.exe`. The launcher owns the control pipes, closes `bb`'s stdin after setup, discards its stdout and copies frames over a loopback socket guarded by a random token.

Set `BB` to the full path of `bb.exe` and run `bazel test //tests:protocol_windows --test_arg=babashka` to exercise the launcher and a real notebook session. Without `bb`, the suite still tests the bridge with an echo worker.

The launcher cannot replace `/bin/sh` on macOS or Linux: there the host requires a notebook worker to have no child processes after each cell, and `bb` would be the launcher's child.

## Behaviour

- Cells are read form by form in namespace `user` (`:bb`/`:clj` reader conditionals). The last non-nil value is printed with `prn`.
- **Bindings, stack and pop:** each successful cell records a checkpoint of `user`'s mappings, var roots and aliases. A failed cell restores it, and `pop` restores the checkpoint from before the last cell. State inside atoms and other namespaces, files and processes is not rolled back.
- **Inspect:** independent read-only cells run in fresh workers.
- **Draft checks:** parsed with the bundled `edamame` reader. Only the first syntax error is reported.
- **Helpers:** `run`, `read-lines`, `read-many`, `parallel`, `parallel-capture`, `count-matches` and `replace-once` match the bundled modes. `babashka.process/shell` writes to the cell output, and per-call `env` applies to child processes, since the JVM cannot change its own environment.

`run`, `parallel`, `parallel-capture` and `spawn` use `freehands rg` when `rg` is not on `PATH`.

## Managed jobs

Call the helpers on the evaluation thread, not in a future. Start a build in one cell and collect it after independent work:

```clojure
(def build (spawn "cargo" ["test"] 600))
;; Later cell:
(wait-job build)
```

`spawn` takes a program, a vector of string arguments and an optional timeout in seconds (default 120). `poll` reports completion. `wait-job` prints combined output and returns the exit code. `cancel` stops and collects the job instead. Use the same notebook and turn for all calls.

The [host supervisor](../../../docs/code-mode-protocol.md#managed-jobs) allows up to eight outstanding jobs. Start jobs only in unpeered `eval` calls without edits. Turn completion, interruption or notebook reset stops uncollected jobs.

## Protocol benchmarks

These optional providers ship `benchmarks.json` fixtures for the [protocol benchmark](../../../docs/code-mode-protocol.md#protocol-benchmarks). It only scans `code_modes/*/`, so point it at a scratch root that holds copies of the fixtures and executable wrappers named `freehands_babashka` and `freehands_nbb` (for Babashka, the wrapper runs the same `exec bb worker.clj 3<&0 4>&1 </dev/null >/dev/null` as `plugin.toml`):

```sh
cd tools/worker_bench
BUILD_WORKSPACE_DIRECTORY=/tmp/fhbench FREEHANDS_BENCH_DIRS=/tmp/fhbench/bin cargo bench --bench protocol
```

Apple M1 Max, macOS, bb 1.12.218, Node 24.22 with nbb 1.6.215. Bundled modes are the `cargo install` release builds. Criterion point estimates in milliseconds (10 samples). Measured with the same harness and workloads as the [published tables](../../../docs/code-mode-protocol.md#protocol-benchmarks), on different hardware.

| Operation | Bash | JavaScript | OCaml | Starlark | Babashka | nbb |
|---|---:|---:|---:|---:|---:|---:|
| Eval | 5.703 | 0.089 | 0.702 | 0.064 | 1.188 | 4.431 |
| Inspect (after startup) | 5.651 | 1.074 | 0.771 | 0.177 | 2.172 | 6.530 |
| Define binding | NA | 0.079 | 0.910 | 0.036 | 1.106 | 4.481 |
| Stack | NA | 0.543 | 0.404 | 0.548 | 0.899 | 1.337 |
| Pop | NA | 0.064 | 0.468 | 0.062 | 1.993 | 6.976 |
| Draft check | NA | 1.375 | 0.088 | 0.026 | 0.084 | 1.519 |
| Read 64 KiB | 8.102 | 0.129 | 0.874 | 0.097 | 1.236 | 4.567 |
| Write small file | 6.018 | 0.132 | 0.921 | 0.111 | 1.210 | 4.183 |
| Read 64 KiB and count | NA | 0.330 | 6.358 | 0.261 | 2.737 | 6.111 |
| Startup | 1.900 | 4.650 | 145.7 | 4.327 | 27.025 | 134.6 |
| Prompt (including launch) | 1.926 | 3.001 | 51.179 | 4.638 | 27.634 | 145.0 |
| Inspect (including startup) | 7.618 | 5.935 | 146.2 | 4.484 | 27.797 | 140.8 |
| Draft check (including startup) | NA | 4.592 | 51.050 | 4.392 | 27.117 | 138.2 |

Verified replies per second, median of five closed-loop trials:

| Workload | Bash | JavaScript | OCaml | Starlark | Babashka | nbb |
|---|---:|---:|---:|---:|---:|---:|
| Eval, 1 client | 170.49 | 6541.85 | 1609.53 | 8385.01 | 802.53 | 1234.45 |
| Inspect (including startup), 1 client | 125.60 | 156.52 | 6.74 | 201.10 | 34.69 | 6.99 |
| Inspect (including startup), 4 clients | 389.61 | 510.19 | 25.76 | 661.74 | 106.72 | 24.20 |

Babashka starts in about 27 ms (a native SCI image) and evaluates each cell in about 1 ms, which includes checkpointing the `user` namespace. nbb pays about 135 ms to boot Node and nbb, so speculative inspection workers matter more. Its Criterion eval latency (about 4 ms) is higher than its closed-loop throughput suggests (about 0.8 ms per reply); Node's event-loop and GC scheduling differ between the two loops.

Windows support is experimental (see above). For ClojureScript, see the [nbb provider](../nbb/README.md). Workers are unsandboxed; only run trusted code.
