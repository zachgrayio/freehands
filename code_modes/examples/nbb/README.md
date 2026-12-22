# nbb (ClojureScript) example worker

A third-party [protocol example](../../../docs/code-mode-protocol.md) that runs ClojureScript in a persistent [nbb](https://github.com/babashka/nbb) interpreter on Node.js 18+. Unlike the [Babashka example](../babashka/README.md), it needs no shell launcher, so it also runs on Windows.

```mermaid
flowchart LR
    Host[Freehands] -->|framed JSON on stdin/stdout| Shim[worker.mjs]
    Shim -->|check / eval / restore| NB[notebook.cljs in nbb]
    NB -->|namespace user| Cells[Cell code]
    Cells -->|process.stdout/stderr, child stdio| File[Cell output file]
    Shim -->|status, depth, bindings| Host
```

## Install

```sh
cp -R code_modes/examples/nbb ~/.freehands/plugins/nbb   # any trusted directory
cd ~/.freehands/plugins/nbb && npm install                # installs the pinned nbb
# Set `command` in plugin.toml to your node, e.g. $(which node)
freehands code_mode add nbb ~/.freehands/plugins/nbb
freehands code_mode check nbb
freehands --tool nbb
```

## Pipe handling

[worker.mjs](worker.mjs) owns the protocol. Node.js has no portable way to move fds, so the shim keeps the control pipes and routes everything else around them:

- Frames are read from the `process.stdin` stream and written synchronously to fd 1, never via `process.stdout`.
- `process.stdout.write` and `process.stderr.write`, and therefore `println`, `console.log` and `console.error`, are redirected to the current cell's output file and discarded between cells.
- `child_process` functions are wrapped. Inherited stdin becomes `ignore`, inherited stdout and stderr become the output file, and the sync variants no longer inherit stderr. Children never see the control pipes.
- Per-call `env` is applied to `process.env` and reverted afterwards, along with the working directory.

## Behaviour

- Cells are evaluated with nbb's `loadString` in namespace `user`. A returned promise is awaited, and `(await ...)` works at the top level of a cell.
- **Bindings, stack and pop:** each successful cell records a checkpoint of `user`'s mappings, var roots and aliases. A failed cell restores it, and `pop` restores the checkpoint from before the last cell. Atoms, JS objects, files and processes are not rolled back.
- **Inspect:** independent read-only cells run in fresh workers. **Draft checks** use nbb's bundled `edamame` reader and report the first syntax error.
- **Helpers:** `run` (sync), `read-lines`, `read-many`, `count-matches` and `replace-once` match the bundled modes. `parallel` and `parallel-capture` return promises.
- [prompt.md](prompt.md) holds the model instructions.

## Protocol benchmarks

The examples ship `benchmarks.json` fixtures for the [protocol benchmark](../../README.md#protocol-benchmarks). It only scans `code_modes/*/`, so point it at a scratch root that holds copies of the fixtures and executable wrappers named `freehands_babashka` and `freehands_nbb` (for Babashka, the wrapper runs the same `exec bb worker.clj 3<&0 4>&1 </dev/null >/dev/null` as `plugin.toml`):

```sh
cd tools/worker_bench
BUILD_WORKSPACE_DIRECTORY=/tmp/fhbench FREEHANDS_BENCH_DIRS=/tmp/fhbench/bin cargo bench --bench protocol
```

Apple M1 Max, macOS, bb 1.12.218, Node 24.22 with nbb 1.6.215. Bundled modes are the `cargo install` release builds. Criterion point estimates in milliseconds (10 samples). Measured with the same harness and workloads as the [published tables](../../README.md#protocol-benchmarks), on different hardware.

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

Not implemented: managed jobs. Code that writes directly to fd 1 (for example `fs.writeSync(1, ...)`) bypasses the redirection and corrupts the stream. Workers are unsandboxed; only run trusted code.
