# Code modes

A code mode is an executable that runs programs for Freehands. In persistent modes, you and the model share one live interpreter. The host owns scheduling, timeouts, process cleanup and the **Code** view; the worker owns language semantics, bindings and model instructions.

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

[OCaml](ocaml/README.md), [Starlark](starlark/README.md), [JavaScript](javascript/README.md), [C++](cpp/README.md) and [SQL (DuckDB)](sql/README.md) keep state across cells as persistent notebook runtimes. [Bash](bash/README.md) starts a fresh shell per call. Inspections never inherit live bindings. See [Code modes](../docs/code-modes.md) for using and switching modes.

## Add a provider

1. Start from the [Python example](examples/python/README.md) or the [Rust wire types](protocol/src/lib.rs). A third-party worker needs no host change or specific language.
2. Declare only supported capabilities in `plugin.toml`. Implement `prompt`, `initialize` and `execute` (`eval`) first; reserve stdout for protocol frames and flush program output to the supplied file before replying.
3. Follow the [protocol v1 reference](../docs/code-mode-protocol.md) for registration, limits and optional operations. **Workers are not sandboxed**—test in a disposable project. `freehands code_mode check NAME` verifies startup and prompt negotiation, not cell evaluation.

## Protocol benchmarks

Run Criterion latency, batch throughput and host inspector-pool benchmarks locally against optimized builds ([Bazel setup](../bazel/README.md)):

```sh
bazel build -c opt //:freehands
bazel run -c opt //tools/worker_bench:protocol -- --bench
bazel run -c opt //tools/worker_bench:protocol -- --throughput
bazel run -c opt //tools/worker_bench:inspectors -- --bench
```

Replace `--bench` with `--test` for a quick correctness pass. The [protocol runner](../tools/worker_bench/benches/protocol.rs) reads each provider's `benchmarks.json` (see [Starlark's fixture](starlark/benchmarks.json)) and looks for `freehands_NAME` in `bazel-bin/src/bin` (override with `FREEHANDS_BENCH_DIRS`, separated by `;` on Windows or `:` on Unix). For task-level agent results, see [docs/benchmarks.md](../docs/benchmarks.md).
