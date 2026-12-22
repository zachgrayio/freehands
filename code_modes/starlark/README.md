# Starlark notebook

Run `bazel run //:freehands -- --tool starlark` from the repository root, or switch with `/code starlark` between turns.

```mermaid
flowchart LR
    Last[Last frozen module] -->|eval imports bindings| New[Temporary module]
    Cell[Parsed cell] --> New
    New -->|success| Freeze[Freeze and push checkpoint]
    New -->|failure| Discard[Discard temporary module]
    Freeze -->|pop| Last
```

In **Code**, submit `xs = [1, 2, 3]` and then `[x * x for x in xs]` in separate cells. **Previous values are frozen.** Use `xs = xs + [4]` instead of `xs.append(4)`. Starlark supports comprehensions, not Python generator expressions.

[main.rs](src/main.rs) supplies native Rust globals and commits bindings only after evaluation and freezing succeed. `stack` lists checkpoints; `pop` restores bindings without undoing file changes or processes. `inspect` uses a disposable worker without the live module. Draft checks parse without execution.

See the [prelude examples](prompt.txt) for file and parallel command helpers and [jobs.txt](jobs.txt) for managed jobs. Run `bazel test //code_modes/starlark:freehands_starlark_test` to check the worker.
