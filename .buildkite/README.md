# Buildkite CI

CI pipelines are defined as code in Rust using [rust-buildkite](https://github.com/zachgrayio/rust-buildkite) (`bazel` macros) rather than hand-maintained YAML.

- **[pipeline.yml](pipeline.yml)** is only a VCS mirror of the entrypoint, which is directly stored in the Buildkite backend. It runs the standalone generator crate ([tools/ci/Cargo.toml](../tools/ci/Cargo.toml)) and uploads its stdout into the current build. This is a standard approach to dynamic pipelines in Buildkite.
- **[gen_ci_pipeline.rs](../tools/ci/src/bin/gen_ci_pipeline.rs)** defines all jobs: PR `Rust checks` (`fastbuild`), native Linux/macOS/Windows Bazel test and packaging steps (`fastbuild` on PRs, `opt` on `main` and tags), optional `[bench-modes]` Linux benchmarks, and tag-driven release jobs.
- **[hooks/pre-command](hooks/pre-command)** configures BuildBuddy auth (`BB_API_KEY`) and macOS Bazelisk before commands run. Secrets used by the pipeline: `BB_API_KEY`, `PACKAGES_TOKEN` (toolchain image), and `GITHUB_RELEASE_TOKEN` (protected release tags only).

```rust
let pipeline = pipeline! {
    steps: [
        command { key: "linux", commands: runtime!(commands("linux", mode, tagged, message)) },
        command { key: "macos", agents: { queue: "macos-medium" }, /* ... */ },
        command { key: "windows", agents: { queue: "windows-medium" }, /* ... */ },
        command { key: "release", depends_on: ["linux", "macos", "windows"], /* ... */ }
    ]
};
```

Test and inspect the generated pipeline locally:

```sh
cargo test --locked --manifest-path tools/ci/Cargo.toml
cargo run --locked -q --manifest-path tools/ci/Cargo.toml --bin gen_ci_pipeline
```

## Documentation-only changes

For pre-merge builds, Buildkite evaluates `if_changed` at pipeline upload. If all changes are under `docs/` or are `README.md` files at any depth, only the generator runs. Any other path triggers the normal Rust checks and three native jobs. This includes packaged license notices, even though they are Markdown. Explicit `[bench-modes]` runs, `main` and tags bypass the filter.

## Releases

- **App releases (`vMAJOR.MINOR.PATCH`):** Pushing a protected tag such as `v0.1.0` builds `-c opt` archives on Linux, macOS and Windows and runs [github-release.sh](../tools/ci/github-release.sh) to create a draft GitHub release with `SHA256SUMS` and generated notes.

### OCaml SDK releases

Pushing a protected `ocaml-sdk-vN` tag (such as `ocaml-sdk-v1`) runs the three native `sdk.py` builders and [github-ocaml-sdk-release.sh](../tools/ci/github-ocaml-sdk-release.sh), publishing a non-latest prerelease with `SHA256SUMS` and printing the `ocaml_sdk.prebuilt(...)` block for `MODULE.bazel`.
