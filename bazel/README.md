# Bazel development build

Use Bazelisk from the repository root. `.bazelversion` pins Bazel. On Windows,
`.bazelrc` enables the Microsoft SDK and runtime downloads and sets their EULA
acceptance flags. Review those terms before building.

See the [build commands](../README.md#getting-started) and [native prerequisites](../docs/getting-started.md#build-from-source). `bazel build //:freehands` stages the host, all six workers and runtime resources in `bazel-bin/src/bin/`.

Use `bazel run //:freehands -- code_mode list` to inspect a development build. `bazel run //:freehands` opens the directory where you invoked Bazel, including subdirectories of this checkout. The workspace `.bazelrc` sets `--run_in_cwd`. Build, test and run default to `fastbuild`; keep the same compilation mode to reuse the build graph. To work in another project, run the installed `freehands` there or launch the executable in the build output by absolute path. Keep its workers, manifests and resources beside it.

Use `bazel run -c opt //tools/distribution:install` (or `-- --root DIR`) to [install](../docs/getting-started.md#build-from-source), or `bazel run -c opt //tools/distribution:package` to create a verified archive. Append `-- --check` to the packaging command to discard the archive.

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

See [Protocol benchmarks](../code_modes/README.md#protocol-benchmarks) for the
fixture format and worker performance results on Windows and Linux.

Bazel caches Rust test binaries per target via `rust_test` (libtest).
The Windows suite runs the core IPC fixtures in independent processes.
CI runs the peer stress repetitions uncached on Unix.
