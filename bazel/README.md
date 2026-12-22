# Bazel development build

Use Bazelisk from the repository root. `.bazelversion` pins Bazel. On Windows,
`.bazelrc` enables the Microsoft SDK and runtime downloads and sets their EULA
acceptance flags. Review those terms before building.

Start with the [standard and full command table](../README.md#getting-started) and [native prerequisites](../docs/getting-started.md#build-from-source). Bazel supplies the Rust tools. Run `bazel run -c opt //xtask:install` for the standard distribution or `bazel run -c opt //xtask:install_full` to include C++. Both commands build, verify and install in one step.

| Distribution | Run target | Build output | Create a verified release archive |
|---|---|---|---|
| Standard | `//:freehands` | `bazel-bin/src/bin/` | `bazel run -c opt //xtask:standard -- package` |
| Full | `//src/bin/full:freehands` | `bazel-bin/src/bin/full/` | `bazel run -c opt //xtask:full -- package` |

Use `bazel run //:freehands -- code_mode list` to inspect a development build. `bazel run` starts the app inside the runfiles tree. To work in another project, run the installed `freehands` there or launch the executable in the build output by absolute path. Keep its workers, manifests and resources beside it.

Installation and release packaging require `-c opt`. For a disposable debug archive use `bazel run //xtask:standard -- package --check` or substitute `//xtask:full`. See [installation paths](../docs/getting-started.md#build-from-source) for `--root` and `PATH`.

`MODULE.bazel` resolves Rust crates from the Cargo workspace and lockfile.
The patches here are Bazel-only: use declared native tools, keep build-root
paths out of outputs, and make generated shader and XML inputs available
across isolated build actions. Recheck them when updating affected crates.

## Experimental C++ notebook

```sh
bazel build //src/bin/full:freehands
bazel test //code_modes/cpp:smoke
bazel-bin/src/bin/full/freehands --tool cpp
```

On Windows use `bazel-bin\src\bin\full\freehands.exe --tool cpp`. This separate
layout includes all four standard providers, the C++ worker and Clang builtin headers.
Keep `clang_resources` beside the worker. The first build compiles LLVM from
source. The upstream CLI is a separate target (`bazel build
@llvm-project//clang:clang-repl`); the worker embeds the interpreter directly.

Select `/code cpp` between turns. Try `int x = 21;` in one cell and `x * 2`
in the next. Use `inspect` for fresh, independent reads. The worker runs
native C++20 with your permissions. A crash can discard all bindings.
The `clang_repl_*` patches in `MODULE.bazel` let later cells retry failed
compilations without reusing discarded template definitions or executing
rejected code. When updating LLVM, run `bazel test -c opt //code_modes/cpp:smoke`
before removing these backports. This is compiler error recovery, not undo:
files and other effects of code that already ran are not rolled back.
C++ supports [managed jobs](../docs/collaborative-notebooks.md#c-managed-jobs)
in solo `exec`. The worker does not offer binding previews or draft checking.

The build toolchain is not a runtime SDK. To include standard headers you
need a compatible local C++ development environment: GCC's libstdc++ development
headers and `libstdc++.so.6` on Linux, Xcode Command Line Tools on macOS, or
MSVC and a Windows SDK on Windows. Native symbol resolution depends on the
platform runtime; not all libraries or language features work in the JIT.

### Windows x64 JITLink

Windows x64 builds always use JITLink for `<filesystem>` and typed C++ exceptions:

```powershell
bazel test -c opt //code_modes/cpp:smoke
bazel run -c opt //src/bin/full:freehands -- --tool cpp
```

The worker embeds the ORC runtime. No `orc_rt.lib` sidecar or developer shell
is required. Install the MSVC x64 C++ build tools and Windows SDK on the
machine running the notebook. ORC locates `vcruntime.lib`, `msvcrt.lib`,
`msvcprt.lib` and `ucrt.lib` there at startup. Keep `clang_resources` next to
the worker as usual. The worker never retries a cell with another linker.

## Tests and benchmarks

```sh
bazel test //...                       # Standard tests on the current platform
bazel test //tests:peer_stress         # One integration suite
bazel test //src:core_test //src/bin:cli_test
bazel test --config=checks //...       # Also run Clippy and Rustfmt
bazel run -c opt //tools/worker_bench:helpers -- --bench
```

[Buildkite](../.buildkite/README.md) runs the tests natively on Linux, macOS
and Windows. Each invocation selects `ci` plus `ci_linux`, `ci_macos` or `ci_windows`.
Only the hosted jobs add BuildBuddy credentials. Linux and macOS keep fetched
repositories on a cache volume, not a second action cache. Windows runs the host
suites through per-target `_windows` wrappers for short IPC paths and process
isolation. The experimental C++ smoke test remains explicit.

See [Protocol benchmarks](../code_modes/README.md#protocol-benchmarks) for the
fixture format and worker performance results on Windows and Linux.

Bazel caches Rust test binaries per target via `rust_test` (libtest).
The Windows suite runs the core IPC fixtures in independent processes.
CI runs the peer stress repetitions uncached on Unix;
`cargo nt --workspace --exclude worker_bench` is the local Cargo path.
