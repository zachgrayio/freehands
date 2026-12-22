# Bazel development build

Use Bazelisk from the repository root. `.bazelversion` pins Bazel. On Windows,
`.bazelrc` enables the Microsoft SDK and runtime downloads and sets their EULA
acceptance flags. Review those terms before building.

See the [build commands](../README.md#getting-started) and [native prerequisites](../docs/getting-started.md#build-from-source). `bazel build //:freehands` stages the host, all six workers and runtime resources in `bazel-bin/src/bin/`.

Use `bazel run //:freehands -- code_mode list` to inspect a development build. `bazel run //:freehands` opens the directory where you invoked Bazel, including subdirectories of this checkout. The workspace `.bazelrc` sets `--run_in_cwd`. Build, test and run default to `fastbuild`; keep the same compilation mode to reuse the build graph. To work in another project, run the installed `freehands` there or launch the executable in the build output by absolute path. Keep its workers, manifests and resources beside it.

Use `bazel run -c opt //tools/distribution:install` to [install](../docs/getting-started.md#build-from-source) or `bazel run -c opt //tools/distribution:package` to create a verified archive. Append `-- --check` to the packaging command to discard the archive.

`MODULE.bazel` resolves Rust crates from the Cargo workspace and lockfile.
The patches here are Bazel-only: use declared native tools, keep build-root
paths out of outputs, and make generated shader and XML inputs available
across isolated build actions. Recheck them when updating affected crates.

## Experimental C++ notebook

```sh
bazel build //:freehands
bazel test //code_modes/cpp:smoke
bazel-bin/src/bin/freehands --tool cpp
```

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

For the opt-in `--//:bundled_cpp` experiment, see [bundled SDK](../code_modes/cpp/README.md#experimental-bundled-sdk).

By default the build toolchain is not a runtime SDK. To include standard headers you
need a compatible local C++ development environment: GCC's libstdc++ development
headers and `libstdc++.so.6` on Linux, Xcode Command Line Tools on macOS, or
MSVC and a Windows SDK on Windows. Native symbol resolution depends on the
platform runtime; not all libraries or language features work in the JIT.

### Windows x64 JITLink

Windows x64 builds always use JITLink for `<filesystem>` and typed C++ exceptions:

```powershell
bazel test -c opt //code_modes/cpp:smoke
bazel run -c opt //:freehands -- --tool cpp
```

The worker embeds the ORC runtime. No `orc_rt.lib` sidecar or developer shell
is required. Install the MSVC x64 C++ build tools and Windows SDK on the
machine running the notebook. ORC locates `vcruntime.lib`, `msvcrt.lib`,
`msvcprt.lib` and `ucrt.lib` there at startup. Keep `clang_resources` next to
the worker as usual. The worker never retries a cell with another linker.

## Tests and benchmarks

```sh
bazel test //...
bazel test //src:core_test //src/bin:cli_test //tests:protocol
bazel build --config=checks //...  # Clippy and rustfmt only
bazel run -c opt //tools/worker_bench:helpers -- --bench
```

Windows automatically uses short-path wrappers for host tests in `//...`.
When selecting individual host tests on Windows, append `_windows` to their names.
Use `--test_arg=substring` to filter a Rust suite.

The [Buildkite generator](../.buildkite/README.md) runs with Cargo before Bazel is available.
Each platform uses one compilation mode and one CI configuration throughout the job.
BuildBuddy stores action results; only dependency downloads use hosted cache volumes.

See [Protocol benchmarks](../code_modes/README.md#protocol-benchmarks) for the
fixture format and worker performance results on Windows and Linux.

Bazel caches Rust test binaries per target via `rust_test` (libtest).
The Windows suite runs the core IPC fixtures in independent processes.
CI runs the peer stress repetitions uncached on Unix.
