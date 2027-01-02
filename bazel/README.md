# Bazel development build

Use Bazelisk from the repository root. `.bazelversion` pins Bazel. On Windows,
`.bazelrc` enables the Microsoft SDK and runtime downloads and sets their EULA
acceptance flags. Review those terms before building.

See the [build commands](../README.md#getting-started) and [native prerequisites](../docs/getting-started.md#build-from-source). `bazel build //:freehands` stages the host, bundled workers, optional provider definitions and runtime resources in `bazel-bin/src/bin/`.

Use `bazel run //:freehands -- code_mode list` to inspect a development build. `bazel run //:freehands` opens the directory where you invoked Bazel, including subdirectories of this checkout. The workspace `.bazelrc` sets `--run_in_cwd`. Build, test and run default to `fastbuild`; keep the same compilation mode to reuse the build graph. To work in another project, run the installed `freehands` there or launch the executable in the build output by absolute path. Keep its workers, manifests and resources beside it.

`bazel build -c opt //tools/distribution:archive` produces the platform archive directly with `rules_pkg`. `//:freehands` and the archive use the same Blood host. `//src/bin:freehands-rust` is the separate Rust reference.

Use `bazel run -c opt //tools/distribution:install` (or `-- --root DIR`) to [install](../docs/getting-started.md#build-from-source), or `bazel run -c opt //tools/distribution:package` to create a verified archive. Append `-- --check` to the packaging command to verify the archive without copying it to the workspace root.

`MODULE.bazel` resolves Rust crates from the Cargo workspace and lockfile.
The patches here are Bazel-only: use declared native tools, keep build-root
paths out of outputs, and make generated shader and XML inputs available
across isolated build actions. Recheck them when updating affected crates.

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

See [Protocol benchmarks](../docs/code-mode-protocol.md#protocol-benchmarks) for the
benchmark commands and fixture format.

Bazel caches Rust test binaries per target via `rust_test` (libtest).
The Windows suite runs the core IPC fixtures in independent processes.
CI runs the peer stress repetitions uncached on Unix.

## Full source build (OCaml SDK)

To build the locked OCaml 5.3 compiler, runtime and opam packages completely
from source without relying on prebuilt OCaml SDK archives, run the standalone
packager locally:

```sh
python3 code_modes/ocaml/toolchain/sdk.py --dir /absolute/path/to/ocaml-sdk
```

This runs [bootstrap.sh](../code_modes/ocaml/toolchain/bootstrap.sh) in a clean
temporary `OPAMROOT` (using your native C toolchain and opam prerequisites),
verifies the exported compiler with [bytecode.py](../code_modes/ocaml/toolchain/bytecode.py),
and writes a relocatable `ocaml_sdk/` + `runtime/` directory.

Point Bazel at that locally built directory using the `//bazel:ocaml_sdk.bzl`
Bzlmod module extension—either via environment variable (no `MODULE.bazel` edit):

```sh
bazel build --repo_env=FREEHANDS_OCAML_SDK=/absolute/path/to/ocaml-sdk //...
```

or by adding a `local` tag in `MODULE.bazel`:

```starlark
ocaml_sdk = use_extension("//bazel:ocaml_sdk.bzl", "ocaml_sdk")
ocaml_sdk.local(path = "/absolute/path/to/ocaml-sdk")
use_repo(ocaml_sdk, "ocaml_sdk")
```

To build a portable release archive locally instead of an unpacked directory,
run `python3 code_modes/ocaml/toolchain/sdk.py` (writes
`ocaml-sdk-<triple>.{tar.gz,zip}` and checks dynamic library portability).
Maintainers can publish archives for all three platforms in CI by pushing a
protected `ocaml-sdk-vN` tag (see [.buildkite/README.md](../.buildkite/README.md#ocaml-sdk-releases)).
