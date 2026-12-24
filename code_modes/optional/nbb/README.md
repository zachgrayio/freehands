# nbb (ClojureScript)

An optional [protocol v1 provider](../../../docs/code-mode-protocol.md) that runs ClojureScript in a persistent [nbb](https://github.com/babashka/nbb) interpreter on Node.js. It runs on Linux, macOS and Windows.

```mermaid
flowchart LR
    Host[Freehands] -->|framed JSON on stdin/stdout| Shim[worker.mjs]
    Shim -->|check / eval / restore| NB[notebook.cljs in nbb]
    NB -->|namespace user| Cells[Cell code]
    Cells -->|process.stdout/stderr, child stdio| File[Cell output file]
    Shim -->|status, depth, bindings| Host
```

## Install

With [mise](https://mise.jdx.dev/) on `PATH`, open **Settings**, select `nbb` under `auto_providers`, choose **Apply** and approve installation. Freehands ships the worker and lockfiles. Mise installs Node.js and the `npm:nbb` dependency graph. You don't need a system Node.js installation or a separate `npm install`.

Alternatively, install and start an nbb-only session from the CLI:

```sh
freehands code_mode install nbb
freehands --tool nbb
```

The saved manifest passes the absolute `nbb` executable path to `worker.mjs`. Node resolves the nbb library relative to that path, not the project directory. Keep `.mise/locks/` together with `mise.lock` when distributing the provider.

For standalone worker development only, run `npm install` and `node --test worker.test.mjs` here to check framing and child output using local dependencies.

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

`run`, `parallel`, `parallel-capture` and `spawn` use `freehands rg` when `rg` is not on `PATH`.

## Managed jobs

The job helpers return promises. Use `await` in a top-level `def` to save the job ID, not the promise. The notebook waits for the final promise in a cell.

```clojure
(def build (await (spawn "cargo" ["test"] 600)))
;; Later cell:
(wait-job build)
```

`spawn` takes a program, a vector of string arguments and an optional timeout in seconds (default 120). `poll` reports completion. `wait-job` prints combined output and returns the exit code. `cancel` stops and collects the job instead. Use the same notebook and turn for all calls.

The [host supervisor](../../../docs/code-mode-protocol.md#managed-jobs) allows up to eight outstanding jobs. Start jobs only in unpeered `eval` calls without edits. Turn completion, interruption or notebook reset stops uncollected jobs.

## Performance

nbb pays about 135 ms to boot Node and nbb, so speculative inspection workers matter more. Its Criterion eval latency (about 4 ms) is higher than its closed-loop throughput suggests (about 0.8 ms per reply); Node's event-loop and GC scheduling differ between the two loops. See the [Babashka provider](../babashka/README.md#protocol-benchmarks) for the full comparison.

Code that writes directly to fd 1 (for example `fs.writeSync(1, ...)`) bypasses the redirection and corrupts the stream. Workers are unsandboxed; only run trusted code.
