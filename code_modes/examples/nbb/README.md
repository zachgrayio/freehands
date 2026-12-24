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

Run `node --test worker.test.mjs` in the example directory after `npm install` to check framing and child output.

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

## Performance

nbb pays about 135 ms to boot Node and nbb, so speculative inspection workers matter more. Its Criterion eval latency (about 4 ms) is higher than its closed-loop throughput suggests (about 0.8 ms per reply); Node's event-loop and GC scheduling differ between the two loops. See the [Babashka example](../babashka/README.md#protocol-benchmarks) for the full comparison.

Not implemented: managed jobs. Code that writes directly to fd 1 (for example `fs.writeSync(1, ...)`) bypasses the redirection and corrupts the stream. Workers are unsandboxed; only run trusted code.
