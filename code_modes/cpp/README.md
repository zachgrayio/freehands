# C++ notebook

`freehands_cpp` embeds Clang's incremental C++20 interpreter. LLVM compiles cells to native code **inside the supervised worker**. The worker does not launch `clang-repl` or a separate compiler process for each cell. Native code runs with your permissions.

## Try it

From the repository root, run the Bazel target. The first build compiles LLVM from source.

```sh
bazel run -c opt //:freehands -- --tool cpp
```

In **Code** (`/code`), submit `int x = 21;` and then `x * 2` as separate cells. The second prints `42`. Use top-level statements, not `main()`. Omit the last semicolon to display a scalar result. Include headers you need, such as `<filesystem>`.

## Performance

`freehands_cpp` stays fast because it avoids the usual compile-link-run loop on every cell:

- **Resident incremental compiler:** `clang::IncrementalCompilerBuilder` initializes Clang, the C++20 standard library headers, and the `fh::*` prelude once per worker. Each subsequent `eval` cell compiles incrementally into native machine code inside LLVM ORC JIT—no per-cell compiler launch, header re-parsing, or external linker invocation.
- **Direct in-process Rust bridge:** [prelude.inc](prelude.inc) binds `fh::*` helpers directly to the worker's in-process `fh_call` function pointer, running file I/O, match counting, and parallel subprocess helpers natively in Rust without spawning helper processes.
- **Speculative prewarming:** Cold startup takes ~400 ms to initialize Clang and compile the prelude. With `prewarm_inspect = true`, Freehands prepares fresh single-use inspectors while waiting on the model, hiding startup behind model latency.

Measured with `-c opt` release workers on Windows x64 (Intel Core i9-14900K):

| Operation | Cold | Warm / prewarmed | Notes |
|---|---:|---:|---|
| Worker startup (`initialize` + prelude) | 403 ms | — | Paid once per live session |
| `eval` (JIT compile + run scalar cell) | — | **15.0 ms** | 64.9 cells/s closed-loop (faster than Git Bash at 20.7 ms) |
| `fh::read` / `fh::write` / `fh::count_matches` (64 KiB) | — | 52.2 / 52.4 / 57.5 ms | Warm cell using Rust prelude helpers |
| Host `inspect` (single call, active time) | 452.5 ms | **20.5 ms** | **22.0× faster** with `prewarm_inspect` |
| Host `inspect` (4 parallel calls, active time) | 456.0 ms | **22.5 ms** | **20.3× faster** with `prewarm_inspect` |

See [protocol benchmarks](../../docs/code-mode-protocol.md#protocol-benchmarks) for cross-language comparisons, throughput, and reproduction commands.

## Bundled SDK

All builds, tests and releases use the same self-contained notebook SDK—no host C++ compiler, Visual Studio, Xcode, or system headers are required on the target machine. Keep the entire `clang_resources` directory next to `freehands_cpp`, including `sysroot`, Clang's builtin `include` tree, the [third-party notices](NOTICES.md) and license texts in `licenses/`. Clang runs with `-std=c++20 -nostdinc` and explicit `-resource-dir` and `-isystem` paths into `clang_resources/`. The notebook does not launch Zig or fall back to a host development SDK.

- **Windows x64:** LLVM-MinGW UCRT headers, `libc++.dll` and `libunwind.dll` loaded explicitly from `clang_resources` (`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`, never searching the workspace). The worker still needs the Visual C++ runtime, not the SDK or import libraries; [BUILD.bazel](BUILD.bazel) exports the required UCRT and `vcruntime140` entry points directly from the worker. Clang emits MinGW ABI IR (`--target=x86_64-w64-windows-gnu -D_UCRT`); the native COFF backend keeps ORC initializer and unwind sections. [mingw_jit.h](mingw_jit.h) binds DLL data and wraps cell initializers so exceptions don't escape into the MSVC host. This is not a general MinGW linker; not all CRT functions or Windows libraries are exposed.
- **Linux x64:** Zig's glibc and kernel headers (glibc 2.36 baseline, `-D__GLIBC_MINOR__=36`), with LLVM-project `libc++`, `libc++abi` and `libunwind` statically linked (`alwayslink`) into the worker and exported via `-Wl,--export-dynamic`.
- **macOS arm64:** Zig's Darwin C headers and LLVM-project `libc++` headers. Symbols resolve from the OS runtimes, with `-Wl,-export_dynamic` keeping Clang's JIT value-capture hooks alive under `-c opt` dead-stripping. This is not the Apple framework SDK.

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

[main.cpp](main.cpp) handles the [worker protocol](../../docs/code-mode-protocol.md), initializes Clang and loads the prelude once per interpreter. `eval` retains declarations. `inspect` gets the same prelude but no live bindings. [Prewarming](../../docs/code-modes.md) can hide setup time without reusing an interpreter that ran a cell.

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

- **Windows x64:** [JITLink](windows_jit.h) uses the embedded ORC COFF runtime and MinGW cell ABI. The [memory mapper](windows_jit_memory.h) keeps code and unwind records in range across cells. It reserves address space and commits pages on demand.
- **Linux and macOS:** Clang selects the executor using the [bundled SDK](#bundled-sdk).
- **Failures:** The [LLVM patches](../../MODULE.bazel) let later cells retry rejected declarations without executing discarded code. This is not undo. A crash or timeout can lose bindings; files and other side effects remain. Finish threads and directly launched subprocesses before returning. There is no `stack` or `pop`. The binding preview shows up to 512 top-level declarations from successful cells, not JIT values. Drafts use a separate syntax-only Clang frontend. It does not load headers, the prelude, or previous cells; lookup and type errors can still occur at execution.

After changing Clang, the JIT or the prelude, run `bazel test //code_modes/cpp:smoke`. The [smoke test](smoke.py) runs on Linux, macOS and Windows in CI: it strips `INCLUDE`, `LIB`, `CPATH`, `CPLUS_INCLUDE_PATH`, `VCINSTALLDIR` and `WindowsSdkDir`, points `SDKROOT` at a nonexistent path to prove zero host-SDK reliance, verifies bundled notices, tests template and failed-cell recovery, and executes a continuous 2,048-cell session exercising C++20 `std::span`, `std::thread`, `std::filesystem` and `dynamic_cast`/exception unwinding across cells.
