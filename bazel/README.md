# Bazel development build

Use Bazelisk from the repository root. `.bazelversion` pins Bazel. On Windows,
`.bazelrc` enables the Microsoft SDK and runtime downloads and sets their EULA
acceptance flags. Review those terms before building.

```sh
bazel build //:freehands
bazel run //:freehands -- code_mode list
bazel run //:freehands -- --tool starlark
```

The host, Bash, Starlark, JavaScript and OCaml executables and plugin manifests are staged in
`bazel-bin/dist/`. Run the executable directly from your project directory
for normal workspace discovery; `bazel run` starts inside the runfiles tree.
Install Git, Bash, curl and the [native OCaml prerequisites](../code_modes/ocaml/README.md).
The first build downloads the locked opam toolchain and a pinned V8 archive.
On macOS, install Xcode Command Line Tools (`xcode-select --install`); the LLVM toolchain uses the SDK selected by `xcrun`.
The supported V8 targets are Linux x64, macOS arm64 and Windows x64.

```sh
bazel run -c opt //xtask:full -- install
bazel run -c opt //xtask:full -- install --root /absolute/prefix
bazel run -c opt //xtask:full -- package
```

Packaging uses Bazel runfiles and does not require convenience symlinks. `install` uses
`ROOT/bin` (default: Cargo's install location); close running copies on Windows.
`package` writes a verified archive to the checkout. Use `//xtask:standard` to
omit C++ and the LLVM source build, or `cargo xtask install` for a Cargo-only
build without C++. Installation and release packaging require `-c opt`; use `package --check` to test a debug archive.
Bazel does not automatically trust the source checkout for `.env` loading.

`MODULE.bazel` resolves Rust crates from the Cargo workspace and lockfile.
The patches here are Bazel-only: use declared native tools, keep build-root
paths out of outputs, and make generated shader and XML inputs available
across isolated build actions. Recheck them when updating affected crates.

## Experimental C++ notebook

```sh
bazel build //:freehands_cpp_dist
bazel test //code_modes/cpp:smoke
bazel-bin/cpp_dist/freehands --tool cpp
```

On Windows use `bazel-bin\cpp_dist\freehands.exe --tool cpp`. This separate
layout includes all four standard providers, the C++ worker and Clang builtin headers.
Keep `clang_resources` beside the worker. The first build compiles LLVM from
source. The upstream CLI is a separate target (`bazel build
@llvm-project//clang:clang-repl`); the worker embeds the interpreter directly.

Select `/code cpp` between turns. Try `int x = 21;` in one cell and `x * 2`
in the next. Use `inspect` for fresh, independent reads. The worker runs
native C++20 with your permissions. A crash can discard all bindings.
It does not offer rollback, binding previews, draft checking or managed jobs.

The build toolchain is not a runtime SDK. To include standard headers you
need a compatible local C++ development environment: GCC's libstdc++ development
headers and `libstdc++.so.6` on Linux, Xcode Command Line Tools on macOS, or
MSVC and a Windows SDK on Windows. Native symbol resolution depends on the
platform runtime; not all libraries or language features work in the JIT.

### Windows x64 JITLink

Use the opt-in native COFF linker for `<filesystem>` and typed C++ exceptions:

```powershell
bazel test -c opt --//code_modes/cpp:jitlink //code_modes/cpp:smoke
bazel run -c opt --//code_modes/cpp:jitlink //:freehands_cpp_dist -- --tool cpp
```

The worker embeds the ORC runtime. No `orc_rt.lib` sidecar or developer shell
is required. Install the MSVC x64 C++ build tools and Windows SDK on the
machine running the notebook. ORC locates `vcruntime.lib`, `msvcrt.lib`,
`msvcprt.lib` and `ucrt.lib` there at startup. Keep `clang_resources` next to
the worker as usual. For a cross-build, pass the same flag to the Linux build
and to the Windows prebuilt smoke test.

Omitting the flag selects the RTDyld baseline, which can fail to link
`<filesystem>` and misreport locally thrown values in typed catch handlers.
The worker never retries a cell with another linker.

## Tests and benchmarks

```sh
bazel test //:host_tests //xtask:package_test  # Windows: use //:host_tests_windows
bazel test //tools/ci:pipeline_test //gui:gui_test //code_modes/...
bazel run //tools/ci:gen_ci_pipeline
cargo run --locked --manifest-path tools/ci/Cargo.toml --bin gen_ci_pipeline
bazel build -c opt //:freehands_cpp_dist
bazel run -c opt //tools/worker_bench:protocol -- --bench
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
  matching Clang headers. `--config=ci_windows_jitlink` embeds the COFF runtime.
  Windows runs `smoke.py` with `--jitlink` for filesystem, typed catch, rethrow,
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

The protocol benchmark discovers `code_modes/*/benchmarks.json` workloads and
uses the built workers in `bazel-bin/cpp_dist` by default. Set
`FREEHANDS_BENCH_DIRS` to absolute provider directories in search order
(`;` on Windows, `:` on Unix) to include additional builds. The first matching
worker wins. Missing workers are reported and skipped. Pass `--test` instead
of `--bench` for one correctness pass. Startup ends at the handshake; persistent
cells exclude startup and retirement. Inspections, draft checks and stateless
commands include fresh workers. Workloads use temporary directories.

Bazel caches Rust test binaries per target via `rust_test` (libtest).
The Windows suite runs the core IPC fixtures in independent processes.
CI runs the peer stress repetitions uncached on Unix;
`cargo nt --workspace --exclude worker_bench` is the local Cargo path.
