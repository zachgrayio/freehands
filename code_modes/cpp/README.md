# C++ notebook

`freehands_cpp` embeds Clang's incremental C++20 interpreter. LLVM compiles cells to native code **inside the supervised worker**. The worker does not launch `clang-repl` or a separate compiler process for each cell. Native code runs with your permissions.

## Try it

From the repository root, use the full Bazel distribution. The first build compiles LLVM from source.

```sh
bazel run -c opt //src/bin/full:freehands -- --tool cpp
```

In **Code** (`/code`), submit `int x = 21;` and then `x * 2` as separate cells. The second prints `42`. Use top-level statements, not `main()`. Omit the last semicolon to display a scalar result. Include headers you need, such as `<filesystem>`.

## What runs where

```mermaid
flowchart LR
    Host[Freehands] -->|eval| Live[Persistent Clang interpreter]
    Host -->|inspect| Fresh[Single-use Clang interpreter]
    Live --> JIT[LLVM ORC JIT per worker]
    Fresh --> JIT
    JIT --> Code[Native cell code]
    Code -->|stdout and stderr| Output[Cell output file]
    Code -->|fh helpers| Rust[Rust prelude library]
    Rust -->|Managed job requests| Host
    Output --> Host
```

[main.cpp](main.cpp) handles the [worker protocol](../../docs/code-mode-protocol.md), initializes Clang and loads the prelude once per interpreter. `eval` retains declarations. `inspect` gets the same prelude but no live bindings. [Prewarming](../../docs/collaborative-notebooks.md) can hide setup time without reusing an interpreter that ran a cell.

```mermaid
sequenceDiagram
    participant Cell as C++ cell
    participant API as fh helper
    participant Rust as Rust library
    Cell->>API: fh::read(path)
    API->>Rust: fh_call with borrowed arguments
    Rust-->>API: Synchronous callback with result bytes
    API-->>Cell: C++ string
```

[prelude.inc](prelude.inc) calls [prelude.rs](prelude.rs) through a function pointer. Each language owns its allocations. A failed helper blocks later helpers in the cell, so a failed replacement cannot silently write empty text. See [prompt.txt](prompt.txt) for examples and limits.

In solo `exec`, the Rust bridge forwards `fh::spawn`, `fh::poll`, `fh::wait` and `fh::cancel` to the host over the worker's private protocol pipes. Only these [managed jobs](jobs.txt) can outlive a cell. The host stops outstanding jobs on turn end, cancellation or reset.

## Linking and recovery

- **Windows x64:** [JITLink](windows_jit.h) uses the embedded ORC COFF runtime and MSVC libraries. The [memory mapper](windows_jit_memory.h) keeps code and unwind records in range across cells. It reserves address space and commits pages on demand.
- **Linux and macOS:** Clang selects the executor. Linux needs compatible libstdc++ headers and runtime; macOS needs an Apple SDK. Windows needs MSVC and the Windows SDK. Keep `clang_resources` beside the worker. See [build and SDK setup](../../bazel/README.md#experimental-c-notebook).
- **Failures:** The [LLVM patches](../../MODULE.bazel) let later cells retry rejected declarations without executing discarded code. This is not undo. A crash or timeout can lose bindings; files and other side effects remain. Finish threads and directly launched subprocesses before returning. There is no `stack`, `pop`, binding preview or draft checking.

After changing Clang, the JIT or the prelude, run `bazel test -c opt //code_modes/cpp:smoke`. The [smoke test](smoke.py) exercises the real worker across cells.
