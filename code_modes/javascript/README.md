# JavaScript notebook

Run `bazel run //:freehands -- --tool javascript` from the repository root, or switch with `/code javascript` between turns.

```mermaid
flowchart LR
    Cell[Cell source] --> Parser[Oxc parser]
    Parser -->|draft check| Diagnostics[Diagnostics only]
    Parser -->|eval| V8[Strict async invocation in V8]
    V8 -->|success| History[Lexical binding layers]
    History -->|next cell| V8
    V8 <-->|prelude| Rust[Rust operations]
```

This is **V8, not Node.js or a browser**. In **Code**, submit `const xs = [1, 2, 3]`, then `xs.map(x => x * x)`. The last expression is awaited and displayed unless it is `undefined`. There are no imports, timers or `fetch`. An unresolved promise resets the notebook.

[cell.rs](src/cell.rs) transforms each cell. [history.rs](src/history.rs) retains lexical bindings, not deep copies of objects. `pop` restores earlier bindings without replaying code; mutations and external effects persist. `inspect` runs in a disposable worker without live bindings.

[prelude.js](src/prelude.js) exposes [Rust operations](src/ops.rs). Use `parallel` for independent synchronous commands, not `Promise.all`. See [prompt.txt](prompt.txt) for examples and [jobs.txt](jobs.txt) for managed jobs.

Run `bazel test //code_modes/javascript:freehands_javascript_test` to check the worker.
