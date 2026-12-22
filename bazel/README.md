# Bazel development build

Use Bazelisk from the repository root. `.bazelversion` pins Bazel. On Windows,
`.bazelrc` enables the Microsoft SDK and runtime downloads and sets their EULA
acceptance flags. Review those terms before building.

Start with the [standard and full command table](../README.md#getting-started) and [native prerequisites](../docs/getting-started.md#build-from-source). Bazel supplies the Rust tools. Run `bazel run -c opt //:install` for the standard distribution or `bazel run -c opt //:install_full` to include C++. Both commands build, verify and install in one step.

| Distribution | Run target | Build output | Create a verified release archive |
|---|---|---|---|
| Standard | `//:freehands` | `bazel-bin/dist/` | `bazel run -c opt //xtask:standard -- package` |
| Full | `//:freehands_full` | `bazel-bin/cpp_dist/` | `bazel run -c opt //xtask:full -- package` |

Use `bazel run //:freehands -- code_mode list` to inspect a development build. `bazel run` starts the app inside the runfiles tree. To work in another project, run the installed `freehands` there or launch the executable in the build output by absolute path. Keep its workers, manifests and resources beside it.

Installation and release packaging require `-c opt`. For a disposable debug archive use `bazel run //xtask:standard -- package --check` or substitute `//xtask:full`. See [installation paths](../docs/getting-started.md#build-from-source) for `--root` and `PATH`. The old `//:freehands_cpp_dist` label remains an alias for `//:freehands_full`.

`MODULE.bazel` resolves Rust crates from the Cargo workspace and lockfile.
The patches here are Bazel-only: use declared native tools, keep build-root
paths out of outputs, and make generated shader and XML inputs available
across isolated build actions. Recheck them when updating affected crates.

## Experimental C++ notebook

```sh
bazel build //:freehands_full
bazel test //code_modes/cpp:smoke
bazel-bin/cpp_dist/freehands --tool cpp
```

On Windows use `bazel-bin\cpp_dist\freehands.exe --tool cpp`. This separate
layout includes all five standard providers, the C++ worker and Clang builtin headers.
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
bazel run -c opt //:freehands_full -- --tool cpp
```

The worker embeds the ORC runtime. No `orc_rt.lib` sidecar or developer shell
is required. Install the MSVC x64 C++ build tools and Windows SDK on the
machine running the notebook. ORC locates `vcruntime.lib`, `msvcrt.lib`,
`msvcprt.lib` and `ucrt.lib` there at startup. Keep `clang_resources` next to
the worker as usual. The worker never retries a cell with another linker.

## Tests and benchmarks

```sh
bazel test //:host_tests //xtask:package_test  # Windows: use //:host_tests_windows
bazel test //tools/ci:pipeline_test //gui:gui_test //code_modes/...
bazel run //tools/ci:gen_ci_pipeline
cargo run --locked --manifest-path tools/ci/Cargo.toml --bin gen_ci_pipeline
bazel run -c opt //tools/worker_bench:helpers -- --bench
```

The generator uses the rust-buildkite Bazel DSL with runtime target patterns:
Buildkite generates the pipeline with Cargo **before** Bazel is installed.
The Linux image supplies Bazelisk. `--config=ci_linux` selects the disk and
repository caches on `/cache/bkcache`. Hosted macOS uses `--config=ci_macos`
with its persistent volume mounted outside the checkout at `/Users/Shared/freehands-cache`. Local builds never select hosted cache paths.

- `[windows]` and release tags run **two** jobs. Linux cross-compiles `//:windows_tests`
  in opt mode using `--config=ci_windows_cross` and the `freehands-windows-msvc`
  volume. Windows extracts that build's archive, runs the native test binaries and
  verifies the distribution with the bundled xtask. No approval step or native Rust build.
- `[windows-cpp]` also builds `//:windows_cpp_tests` on Linux, using the separate
  `freehands-windows-cross` volume. The archive contains the worker, manifest and
  matching Clang headers. The worker embeds the COFF runtime.
  Windows runs `smoke.py` for filesystem, typed catch, rethrow,
  destructor and diagnostic checks before verifying the provider handshake.
- `[macos]`, manual approval or a tag runs macOS. `[cpp]` requests Linux Clang
  checks. `[all-platforms]` enables all platforms including C++.

Windows restores the standalone OCaml worker from Buildkite Packages. Its key
covers the pinned toolchain digest, OCaml sources, prompts, fallback script and
build inputs. Only HTTP 404 triggers native compilation with the bundled bootstrap
and verified opam switch. The worker must pass its handshake before publication.
The archive test runs on both hits and misses. A cold Buildkite disk volume may
rebuild Linux actions; it does not invalidate the OCaml package.

To test another build
locally on Windows, set `FREEHANDS_WINDOWS_CPP` to the absolute path of its
executable and run `bazel test --config=prebuilt_cpp //code_modes/cpp:smoke`.
Without this flag the worker builds from source. `[bench-modes]`
requests Criterion, with reports under `/cache/bkcache/criterion`.

See [Protocol benchmarks](../code_modes/README.md#protocol-benchmarks) for the
fixture format and worker performance results on Windows and Linux.

Bazel caches Rust test binaries per target via `rust_test` (libtest).
The Windows suite runs the core IPC fixtures in independent processes.
CI runs the peer stress repetitions uncached on Unix;
`cargo nt --workspace --exclude worker_bench` is the local Cargo path.
