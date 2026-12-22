# Buildkite CI

[The Rust generator](../tools/ci/src/bin/gen_ci_pipeline.rs) gates branch builds
on `Rust checks`. On `main` and tags it omits that step and starts Linux, macOS
and Windows jobs in parallel immediately. The generator uses `rust-buildkite`
Bazel macros throughout. There are no cross-builds or intermediate artifact transfers.

## Pipeline setup

The Buildkite UI owns the entry point. [pipeline.yml](pipeline.yml) is a **mirror
only**, not the job graph. Paste that bootstrap into the UI. It runs the standalone
Cargo binary in a vanilla Rust image and uploads its stdout into the current build.
Forward `BUILDKITE_BRANCH`, `BUILDKITE_TAG` and `BUILDKITE_MESSAGE` to the container
so the generator can select packaging and optional checks.

The generator's `freehands-generator` volume is mounted at `/cache/generator`
inside Docker. Cargo reuses registry and Git downloads (`CARGO_HOME`) and
compiled dependencies (`CARGO_TARGET_DIR`) there. The generator still runs on
every build; its YAML is never cached.

To test and inspect the generator locally:

```sh
cargo test --locked --manifest-path tools/ci/Cargo.toml
cargo run --locked -q --manifest-path tools/ci/Cargo.toml --bin gen_ci_pipeline
```

Use trusted builds only. Restrict secrets by pipeline and job policy:

- `BB_API_KEY`: BuildBuddy cache read/write and build events for the checks
  and native test steps. The [hook](hooks/pre-command) writes an owner-only ignored rc
  file before Docker mounts the checkout and removes it after the command.
- `PACKAGES_TOKEN`: read access to the Linux toolchain image. To update it,
  build and push [the Dockerfile](../tools/ci/Dockerfile) for Linux x86-64
  under a new tag, then change the image in the pipeline. The container uses
  [Moby's default seccomp profile](../tools/ci/seccomp.json) plus permission
  for `unshare(CLONE_FS)` to isolate the peer thread's umask. Do not run it
  privileged. See [the license](../tools/ci/LICENSE.moby).
- `GITHUB_RELEASE_TOKEN`: only for protected release tags, as described below.

## Tests and caches

On untagged branches other than `main`, `Rust checks` runs
`bazel build --config=ci_checks --config=ci //...` plus the
manual Rust helpers on `linux-small`. It requests only the Clippy and rustfmt
output groups, so the first error stops the build before any platform tests start.
Run `bazel build --config=checks //...` locally for the standard targets.

`bazel test --config=ci_<platform> --config=ci //...` runs on each platform.
Unix jobs also repeat peer stress at 16/12/16 peers without reusing results.
Windows uses Git Bash and runs host tests through short-temp-path wrappers.
See [native prerequisites](../docs/getting-started.md#build-from-source).

Every Bazel command selects `ci` explicitly. It enables remote reads, uploads and
build events, and requires the hook's `buildbuddy_auth` config. Missing headers
fail the job instead of silently leaving the cache disabled. BuildBuddy caches the
OCaml SDK separately from bytecode compilation and linking. The Linux and macOS
Bazel jobs mount only `--repository_cache` on hosted volumes. Windows uses job-local
storage. No job needs another job's build outputs to run its tests.

Each build uses one profile on all platforms. Pull requests use `fastbuild`
for tests and package verification, including optional checks. Pushes to `main`
and tags use `opt` throughout. Only tagged builds upload package archives.
Untagged `main` builds verify the packages locally and upload no artifacts.
All three platforms run `//code_modes/cpp:smoke` as part of `//...`, including
a 2,048-cell session against the same bundled SDK used for packaging. `[bench-modes]` runs Linux Criterion
benchmarks and publishes reports except on untagged `main` builds.

## GitHub releases

Before enabling **Build tags** in the pipeline's GitHub provider settings:

1. Protect `v*` tags in GitHub. Limit creation to trusted release operators and
   prevent updates and deletion. Tag only reviewed commits on `main` that
   contain this pipeline. Buildkite runs the scripts from the tagged checkout.
2. Provide a dedicated `GITHUB_RELEASE_TOKEN` Buildkite secret. Prefer a
   short-lived GitHub App installation token; a fine-grained token limited to
   `zachgrayio/freehands` with **Contents: Read and write** also works. Do not
   reuse `PACKAGES_TOKEN`. Restrict secret access to
   trusted tag builds of this pipeline using Buildkite policy. A step's `if`
   condition alone does not prevent other jobs from requesting a secret.
3. Enable tag builds. Push an annotated or signed tag such as `v0.1.0`.
   The release pattern is `vMAJOR.MINOR.PATCH` (no leading zeroes, suffixes
   or build metadata). Branch names and commit message markers do not qualify.

The release job runs only after all three platform jobs pass. It downloads
those jobs' release archives, verifies the tag still identifies the tested
commit and creates a **draft** with generated notes and `SHA256SUMS`.
It refuses to replace an existing release or draft. Review it before publishing;
the binaries are not code-signed or notarized.

## OCaml SDK releases

To publish prebuilt per-platform OCaml 5.3 SDK archives (Linux x64, macOS
arm64 and Windows x64) after updating `code_modes/ocaml/toolchain/`:

1. Protect `ocaml-sdk-v*` tags in GitHub alongside `v*` and allow them to
   access `GITHUB_RELEASE_TOKEN` in Buildkite secret policy.
2. Push an annotated or signed tag such as `ocaml-sdk-v1` (pattern
   `ocaml-sdk-vN`, no leading zero).

[gen_ci_pipeline.rs](../tools/ci/src/bin/gen_ci_pipeline.rs) detects
`ocaml-sdk-v*` tags and runs only the three native `package_sdk.py` builders
plus [github-ocaml-sdk-release.sh](../tools/ci/github-ocaml-sdk-release.sh).
The release step verifies the commit and tag, publishes a non-latest prerelease
with the three archives and `SHA256SUMS`, and prints the ready-to-paste
`MODULE.bazel` `ocaml_sdk.prebuilt(...)` block with all three SHA-256 hashes.
