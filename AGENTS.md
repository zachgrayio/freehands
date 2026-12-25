# Development

- Run `bazel test //...` from the repository root. Leave test parallelism at its default.
- Synchronize tests on observable events (protocol frames, notifications, barriers or process exit), never sleeps or test-local timeouts. Set the Bazel test `size` for the whole target. Keep product deadlines only when testing deadline behavior.
- For a focused run, use `bazel test //src:core_test`, `bazel test //src/bin:cli_test` or `bazel test //tests:protocol`. On Windows append `_windows` to these host test names. Filter Rust tests with `--test_arg=substring`.
- Run `bazel build --config=checks //...` for Clippy and rustfmt without running tests.
- Use `bazel run //:freehands` for development. Keep build, test and run in the same compilation mode (default `fastbuild`). Reserve `-c opt` for release builds and benchmarks.

## Buildkite pipeline generation only

- Define jobs and conditions declaratively in `tools/ci` with the native `rust_buildkite` DSL (`pipeline!`, `if`, `if_changed`, spreads, and Bazel macros). Keep the Buildkite UI bootstrap and its `.buildkite/pipeline.yml` mirror out of job changes.
- Write `bazel_build!`, `bazel_test!`, and `bazel_run!` directly in each job’s `commands` list. Use inline `if` and `for` for optional and repeated commands, not wrapper macros or command-vector helpers.
- Return a typed `Pipeline` and use `.inline_upload().render()` for stdout. Never assemble or patch jobs imperatively, walk the pipeline to change steps, or use Serde, dynamic `Value` trees, or hand-written YAML/JSON in the generator or its tests. Assert against native step types.
- The [Buildkite generator](.buildkite/README.md) is the Cargo bootstrap exception. Run `cargo test --locked --manifest-path tools/ci/Cargo.toml`.
