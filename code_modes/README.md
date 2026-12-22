# Code modes

A code mode is an executable that runs programs for Freehands. The model and the user share the same live interpreter in persistent modes. The host owns scheduling, timeouts, process cleanup and the **Code** view. The worker owns language semantics, bindings and the instructions the model receives.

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

[OCaml](ocaml/README.md), [Starlark](starlark/README.md), [JavaScript](javascript/README.md), [C++](cpp/README.md) and experimental [SQL (DuckDB)](sql/README.md) keep state across cells. [Bash](bash/README.md) starts a fresh shell per command, even when Freehands reuses its supervisor during a turn. Inspections never inherit live bindings. See [Collaborative notebooks](../docs/collaborative-notebooks.md) for using and switching modes.

## Add a provider

1. Start from the [Python example](examples/python/README.md) or the fuller [Babashka (Clojure)](examples/babashka/README.md) and [nbb (ClojureScript)](examples/nbb/README.md) examples, which also implement inspection, stack and pop, or use the [Rust wire types](protocol/src/lib.rs). A third-party worker needs neither a host change nor a specific implementation language.
2. Declare only supported capabilities in `plugin.toml`. Implement `prompt`, `initialize` and `execute` with `eval` first. The worker must confirm the manifest on startup. Keep stdout for protocol frames and flush program output to the supplied file before replying.
3. Follow the [protocol v1 reference](../docs/code-mode-protocol.md) for registration, wire examples, limits and optional operations. **Workers are not sandboxed.** Test in a disposable project. `freehands code_mode check NAME` checks startup, not evaluation; run a real cell and test error recovery too.

## Host inspection benchmark

```sh
bazel build -c opt //:freehands
bazel run -c opt //tools/worker_bench:inspectors -- --bench
```

The [host benchmark](../tools/worker_bench/benches/inspectors.rs) exercises the real local runner, process supervision, inspection pool and cleanup, without a model or artificial delays. It uses providers with `prewarm_inspect = true`. `immediate` begins cold. Prepared cases supply the previous batch's demand and wait for actual startup completion before timing the request. Criterion reports turn time minus that explicit wait, **not** an end-to-end speedup.

For alternating cold/pooled CSV trials set `INSPECTOR_TRIALS=4` in the environment. Compare `request_ms` with `wall_ms` (includes initialization and retirement); `ready` and `pending` count pool checkouts. For continuous throughput instead, set `INSPECTOR_SECONDS=30` to run four concurrent inspections per wave without waiting for prewarming. Both modes check every result. CI runs Criterion only for `[bench-modes]`.

### Windows x64 host results

Optimized build, single inspection, Criterion point estimates (10 samples). The prepared measurement excludes the wait for a worker that was started after a previous batch. The continuous test uses four lanes over five seconds without a readiness barrier.

| Provider | Cold | Prepared | Continuous cold / s | Continuous pooled / s |
|---|---:|---:|---:|---:|
| C++ | 529.07 ms | 25.14 ms | 7.29 | 7.27 |
| OCaml | 157.65 ms | 5.05 ms | 24.37 | 24.46 |
| JavaScript | 19.67 ms | 3.77 ms | 178.70 | 180.63 |
| Starlark | 15.03 ms | 1.58 ms | 205.71 | 215.08 |

JavaScript and Starlark were measured in a separate run. Including startup and cleanup, median single-inspection wall time across ten paired trials was 20.22 → 19.15 ms for JavaScript and 14.27 → 15.85 ms for Starlark. Pooling moves initialization into the gap between tool batches. The first request still starts cold, and the continuous run shows no meaningful throughput improvement.

## Protocol benchmarks

```sh
bazel build -c opt //:freehands
bazel run -c opt //tools/worker_bench:protocol -- --bench
bazel run -c opt //tools/worker_bench:protocol -- --throughput
```

See [Bazel setup](../bazel/README.md) for prerequisites. Replace `--bench` with `--test` for a correctness pass. The [Criterion runner](../tools/worker_bench/benches/protocol.rs) reads `code_modes/NAME/benchmarks.json` and looks for `freehands_NAME` in `bazel-bin/src/bin`. To override that directory, set `FREEHANDS_BENCH_DIRS` to a list of absolute directories separated by `;` on Windows or `:` on Unix. First match wins. Missing executables are skipped.

To benchmark another provider, adapt [Starlark's fixture](starlark/benchmarks.json). `@` becomes the iteration number. `eval` must output the numeric result of `10000 + @`. Optional `read` reports the byte length of `fixture.txt`, `count` reports the number of `abc` matches, and `write` saves `10000-@` as text in `result.txt`. Each provider runs in a temporary directory.

### Windows

Windows x64, Bazel `-c opt`, C++ with JITLink. These tests use the real worker protocol, not the agent scheduler or a model. For task outcomes see [agent benchmarks](../docs/benchmarks.md).

#### Latency

Criterion point estimates in **milliseconds per operation** (10 samples, 54 cases). NA means the provider does not support the operation or has no benchmark fixture for it.

| Operation | Bash | C++ | JavaScript | OCaml | Starlark |
|---|---:|---:|---:|---:|---:|
| Eval | 26.741 | 12.839 | 0.270 | 0.933 | 0.202 |
| Inspect (after startup) | 26.814 | 12.877 | 1.850 | 0.805 | 0.377 |
| Define binding | NA | NA | 0.229 | 0.984 | 0.095 |
| Stack | NA | NA | 0.623 | 0.384 | 0.732 |
| Pop | NA | NA | 0.272 | 0.364 | 0.291 |
| Draft check | NA | NA | 2.673 | 0.099 | 0.065 |
| Read 64 KiB | 37.636 | 50.859 | 0.381 | 1.026 | 0.315 |
| Write small file | 25.302 | 49.065 | 0.392 | 1.336 | 0.331 |
| Read 64 KiB and count | NA | 46.445 | 0.491 | 7.596 | 0.405 |
| Startup | 4.392 | 576.279 | 8.780 | 148.919 | 6.876 |
| Prompt (including launch) | 4.540 | 8.172 | 5.880 | 57.393 | 6.877 |
| Inspect (including startup) | 30.602 | 562.527 | 10.627 | 146.850 | 7.317 |
| Draft check (including startup) | NA | NA | 8.642 | 55.716 | 6.977 |

Method timing starts **after** `ready` and ends when the client receives and decodes the response. Even with a live notebook, each `inspect` runs in a separate, disposable worker without the session's bindings. Both inspection rows use fresh workers; only the timer start differs. These direct protocol benchmarks bypass the host's [turn-scoped inspector pool](../docs/collaborative-notebooks.md). The benchmark reuses a persistent `eval` worker for up to 128 calls per batch. Bash still launches a shell inside the method. File timings include compiling or interpreting the cell.

Startup measures launch through `ready`. Rows marked `including startup` start before launch and include initialization. Prompt is a first-frame request, not a method on an initialized worker. Each row is sampled independently; do not subtract rows to estimate method costs. None includes shutdown or output verification.

#### Batch throughput

**Verified replies per second**, median of five closed-loop trials. Each client waits for its result before issuing another request. The runner reports the count, elapsed time and range across trials. These are short batches, not sustained capacity estimates.

| Workload | Bash | C++ | JavaScript | OCaml | Starlark |
|---|---:|---:|---:|---:|---:|
| Eval, 1 client | 34.92 | 64.48 | 1198.39 | 269.50 | 1436.29 |
| Inspect (including startup), 1 client | 29.50 | 1.67 | 79.34 | 6.47 | 114.61 |
| Inspect (including startup), 4 clients | 104.12 | 7.18 | 219.99 | 25.19 | 283.60 |

Each eval trial starts with one initialized worker and sends 32 changing arithmetic expressions. Each inspection trial sends eight expressions total, with one disposable worker per request. The inspection timer includes worker startup and retirement. Both timers include reading and checking each result from a distinct output file. Any failed request stops the run.

### Linux

Linux x86-64, Intel Core i9-12900H, Bazel `-c opt`, C++ with JITLink. Measured at `800bc13` using the same protocol and workloads as the Windows results above.

#### Latency

Criterion point estimates in **milliseconds per operation** (10 samples, 54 cases). NA indicates an unsupported operation or missing fixture.

| Operation | Bash | C++ | JavaScript | OCaml | Starlark |
|---|---:|---:|---:|---:|---:|
| Eval | 27.355 | 2.277 | 0.062 | 7.123 | 0.032 |
| Inspect (after startup) | 27.025 | 2.260 | 1.858 | 0.595 | 0.146 |
| Define binding | NA | NA | 0.075 | 7.898 | 0.018 |
| Stack | NA | NA | 0.128 | 13.297 | 0.113 |
| Pop | NA | NA | 0.027 | 6.090 | 0.027 |
| Draft check | NA | NA | 5.610 | 0.101 | 0.055 |
| Read 64 KiB | 28.473 | 37.444 | 0.095 | 5.940 | 0.046 |
| Write small file | 28.003 | 36.244 | 0.059 | 7.272 | 0.028 |
| Read 64 KiB and count | NA | 40.370 | 0.217 | 12.098 | 0.148 |
| Startup | 0.490 | 237.799 | 6.321 | 138.027 | 3.109 |
| Prompt (including launch) | 0.499 | 2.121 | 0.753 | 44.796 | 3.141 |
| Inspect (including startup) | 28.711 | 242.849 | 8.228 | 138.100 | 3.207 |
| Draft check (including startup) | NA | NA | 6.349 | 44.477 | 3.189 |

#### Batch throughput

**Verified replies per second**, median of five closed-loop trials. Each trial includes 32 evaluations or eight inspections total.

| Workload | Bash | C++ | JavaScript | OCaml | Starlark |
|---|---:|---:|---:|---:|---:|
| Eval, 1 client | 36.92 | 675.54 | 10783.97 | 2161.64 | 42005.56 |
| Inspect (including startup), 1 client | 36.03 | 4.09 | 115.94 | 7.17 | 292.88 |
| Inspect (including startup), 4 clients | 133.02 | 15.86 | 436.45 | 26.89 | 1086.75 |
