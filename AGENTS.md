# Development

- Run `bazel test //...` from the repository root. Leave test parallelism at its default.
- For a focused run, use `bazel test //src:core_test`, `bazel test //src/bin:cli_test` or `bazel test //tests:protocol`. On Windows append `_windows` to these host test names. Filter Rust tests with `--test_arg=substring`.
- Run `bazel build --config=checks //...` for Clippy and rustfmt without running tests.
- Use `bazel run //:freehands` for development. Keep build, test and run in the same compilation mode (default `fastbuild`). Reserve `-c opt` for release builds and benchmarks.
- The [Buildkite generator](.buildkite/README.md) is the Cargo bootstrap exception: `cargo test --locked --manifest-path tools/ci/Cargo.toml`. Edit the Rust generator, not the UI bootstrap, to change jobs.
