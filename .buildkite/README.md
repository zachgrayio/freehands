# Freehands CI

The Buildkite web UI owns the bootstrap. [pipeline.yml](pipeline.yml) mirrors it;
committing that file does **not** change the UI. The job builds and tests the
standalone [generator](../tools/ci/src/bin/gen_ci_pipeline.rs) before uploading
its stdout. No Freehands build or opam installation is needed for this job.

## Hosted setup

- Configure the `linux-medium` x86-64 queue, hosted cache volumes, Docker and
  Buildx. Use trusted builds only. The bootstrap can read `GITHUB_LFS_TOKEN`
  for the private diff-base fetch. The repository does not require any LFS pull.
- Linux jobs use the cluster's [internal container registry](https://buildkite.com/docs/agent/buildkite-hosted/internal-container-registry), not Package Registries. Keep the producer and consumers on hosted agents in the same cluster. The Docker plugin expands the fixed `BUILDKITE_HOSTED_REGISTRY_URL` reference at runtime. Do not interpolate branch names or other user-controlled input into the image.
  The host publishes the toolchain on a cache miss. Bump the image revision in the generator when editing [Dockerfile](../tools/ci/Dockerfile). No Linux job needs `PACKAGES_TOKEN`.
- The UI uses `bard-generator`, `/cache/bkcache/cargo-home` and
  `/cache/bkcache/target`. Keep these paths. The root Cargo config selects
  `host-tuple` because the UI runs Cargo from the checkout root, then executes
  `/cache/bkcache/target/x86_64-unknown-linux-gnu/debug/gen_ci_pipeline`.
  Buildkite determines cache sharing across pipelines; the name alone does not
  guarantee a hit. The application steps have a separate `freehands-linux` cache.
- The bootstrap image has Rust 1.97.1. To reuse that compiler instead of letting
  rustup download the application's newer `rust-toolchain.toml` pin, add
  `export RUSTUP_TOOLCHAIN=1.97.1` before the two Cargo commands in the UI.
  Do not apply this override to the generated steps.
- Enable branch and PR builds. Configure tags as described below. Replace any
  required GitHub Actions checks in branch protection with the Buildkite check.

## Jobs

The host checks the registry before building an image. Linux containers run
formatting and strict Clippy for the application, terminal-only configuration,
GUI and generator. Non-main branches run [the test suite](../tools/ci/test.sh)
after lint. `build-tests` builds the CLI and the workspace test binaries without running
them. Its successful exit commits the hosted volume before `test` starts, so a
test failure does not discard compilation. The runner can also start cold if
the volume is unavailable. It fetches locked dependencies, checks the CLI build,
then runs Nextest offline and repeats the 16/12/16 peer stress cases.
Docs-only changes skip lint and tests. `main`, tags and commits with `[postmerge]`
build a Linux `.tar.gz` as a Buildkite artifact. Only stable version tags also
create a draft GitHub release.

[The V8 prefetch wrapper](../tools/ci/v8.sh) caches the target archive under Cargo home before offline builds. When updating the pinned v8 crate, update its version and all three release asset SHA-256 values in the wrapper. The generated Rust binding comes from the locked crate.

Before running the workspace tests, each platform builds a temporary archive with
`cargo xtask package --check`. It extracts the archive outside Cargo's target
tree and verifies each provider with `code_mode check` using an empty home.
Release packaging repeats this check on the optimized distribution before upload.

## GitHub releases

Before enabling **Build tags** in the pipeline's GitHub provider settings:

1. Protect `v*` tags in GitHub. Limit creation to trusted release operators and
   prevent updates and deletion. Tag only reviewed commits on `main` that
   contain this pipeline. Buildkite runs the scripts from the tagged checkout.
2. Provide a dedicated `GITHUB_RELEASE_TOKEN` Buildkite secret. Prefer a
   short-lived GitHub App installation token; a fine-grained token limited to
   `zachgrayio/freehands` with **Contents: Read and write** also works. Do not
   reuse `GITHUB_LFS_TOKEN` or `PACKAGES_TOKEN`. Restrict secret access to
   trusted tag builds of this pipeline using Buildkite policy. A step's `if`
   condition alone does not prevent other jobs from requesting a secret.
3. Enable tag builds. Push an annotated or signed tag such as `v0.1.0`.
   The release pattern is `vMAJOR.MINOR.PATCH` (no leading zeroes, suffixes
   or build metadata). Branch names and commit message markers do not qualify.

Tags bypass native prompts. Each native check packages the optimized host and providers
after its tests pass. Version tags also run the full Linux suite without a
diff filter. The `github-release` job downloads the Linux x86_64 and macOS
arm64 tarballs and Windows x64 ZIP from their specific steps in this build.
It verifies the remote tag still identifies the tested commit, refuses to
replace existing drafts or releases, and creates a **draft** with generated
notes, the three archives and `SHA256SUMS`. Review and publish it in GitHub.
The binaries are not code-signed or notarized. If an upload fails partway,
inspect any existing draft before retrying.

The Docker image maps the private OCaml switch to the hosted volume. Only that
container opts out of nested opam sandboxing. [seccomp.json](../tools/ci/seccomp.json)
is [Moby's default profile](https://github.com/moby/profiles/blob/8c7b0d245fcc96dcb12ded02e1c2a976933cda90/seccomp/default.json)
([Apache 2.0](../tools/ci/LICENSE.moby)) plus one rule: allow `unshare(CLONE_FS)`
for the peer thread's private umask. Do not use privileged mode for these tests.

## Native build and test jobs

Select **Run macOS checks** or **Run Windows checks** on a build. The two
blocks are independent and report `passed` while waiting. Each check depends
only on its own block. Once selected, test failures count. Include `[macos]`,
`[windows]` or `[all-platforms]` in the commit message to skip the corresponding
prompt. Tags run both checks automatically.

Windows downloads the pinned Files archive for each check. macOS keeps one copy in the `freehands-macos-toolchain` cache volume and downloads it only on a cache miss or checksum mismatch. Each platform verifies SHA-256 before extraction and
restores the original prefix before building the CLI and running the workspace
suite. The private OCaml switch must already work offline. Windows runs the
normal peer test but skips the three extra capacity repeats. Build and test
share a single VM; Windows has no hosted cache volume. Linux uses the existing
versioned Docker image and hosted volume, not a duplicate Files archive.

## Native toolchain producers

`toolchain-macos` (`macos-medium`, Apple Silicon) and `toolchain-windows`
(`windows-medium`, x64 MSVC) run independently of Linux. The generator uses
Buildkite's inline `if_changed` lists, not a diff plugin. Both jobs watch the
Rust pin, the shared installer and all four inputs to the opam
stamp (including `windows.patch` on both platforms). Only Windows watches the
PowerShell launcher. A normal application or docs change does not request a
native toolchain. To publish candidates, include `[publish-toolchains]` in a trusted commit that changes the producer inputs. `[all-platforms]` runs checks but does not authorize publication. Since the upload diff spans a whole PR, the generator omits
any producer whose input fingerprint already matches its pin. It hashes the
listed files in order, normalizing CRLF to LF and separating each with NUL.

The jobs need fresh hosts with Git, Bash, curl and native C/C++ tools (Xcode
on macOS; Git for Windows, Visual Studio C++ tools and Windows SDK on Windows).
They do not use Docker, hosted cache volumes or remote sccache. The installer
checks download hashes, installs Rust and Nextest, and runs one notebook
integration test to build and exercise the private OCaml switch. After the test
passes, it uploads to the `zachgray/freehands-toolchains` **Files** registry.
`PACKAGES_TOKEN` must also have Read Packages and Write Packages access there.

The filename is `freehands-toolchain-<platform>-0.0.0-g<full-git-sha>.tgz`, where
`<platform>` is `macos-arm64` or `windows-x64-msvc`. The SemVer prerelease
identifies the exact checkout, not a mutable latest version. A retry checks the
file URL before provisioning and skips an existing package. For subsequent
application commits, pin the SHA of the trusted toolchain build, not the
current application SHA. The download URL is
`https://packages.buildkite.com/zachgray/freehands-toolchains/files/<filename>`.

Restore only trusted archives at the original prefix: `/Users/Shared/freehands-ci`
on macOS or `C:\fhci` on Windows. Set `RUSTUP_HOME`, `CARGO_HOME` and
`FREEHANDS_OPAM_ROOT` to `rustup`, `cargo` and `opam` under that prefix, and
prepend its `cargo/bin` to PATH. The system SDK and compiled application are
not bundled. Publishing a candidate does not change what the tests trust.
After reviewing a new pair of packages, update `TOOLCHAIN_COMMIT`, each
`TOOLCHAIN_SHA256` from the registry and the `MAC_INPUTS` / `WINDOWS_INPUTS`
fingerprints printed by the generator in `gen_ci_pipeline.rs`. If updating
only one platform, keep the other platform on its own verified package SHA.

## Controlling Package Registries usage

Review **Organization → Plan usage** for package storage and transfer. A package record is not a GB; downloads can be charged repeatedly. Deleting an unused version cannot undo earlier transfers.

- For native cleanup, [list Files versions](https://buildkite.com/organizations/zachgray/packages/registries/freehands-toolchains) and check the `TOOLCHAIN_COMMIT` and `TOOLCHAIN_SHA256` pairs above against every supported branch and release tag. Preserve pinned versions regardless of age, pending upgrades and any required rollback pair. Delete only reviewed, unreferenced candidates. A keep-newest rule can remove the active pins.
- After validating the internal registry on Linux, retire the legacy `freehands-ci` Docker images only if no supported checkout or in-flight job still uses them. Multiple manifest records can belong to one tag. Do not prune another pipeline's registry.
- Use platform-specific markers for development. A Windows check still downloads its archive on a fresh VM. Keep the native Files token available for cache misses, but do not grant CI deletion permission.

## Check locally

From the repository root:

```sh
cargo nt --manifest-path tools/ci/Cargo.toml
cargo run --locked -q --manifest-path tools/ci/Cargo.toml --bin gen_ci_pipeline
```

To exercise the Linux suite outside Docker, install the usual native build
prerequisites and Nextest 0.9.154, then run `bash tools/ci/test.sh`.
