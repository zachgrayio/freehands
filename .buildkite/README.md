# Buildkite CI

[The pipeline](pipeline.yml) runs three independent jobs: Linux, macOS and
Windows. Each runs [the same script](../tools/ci/test.sh) on its native agent.
There are no cross-builds, worker downloads or generated job lists.

## Pipeline setup

Configure the Buildkite UI with a single checkout step on `linux-medium`:

```yaml
steps:
  - label: Load pipeline
    agents: { queue: linux-medium }
    command: buildkite-agent pipeline upload .buildkite/pipeline.yml
```

This loads the checked-in YAML into the **same build**. The previous UI
bootstrap still works: `gen_ci_pipeline` just prints that file unchanged.
Once the UI is switched over, the bootstrap no longer needs Cargo, Docker,
a diff-base fetch or the `bard-generator` cache.

Use trusted builds only. Restrict secrets by pipeline and job policy:

- `BB_API_KEY`: BuildBuddy cache read/write and build events for the three
  test steps. The [hook](hooks/pre-command) writes an owner-only ignored rc
  file before Docker mounts the checkout and removes it after the command.
- `PACKAGES_TOKEN`: read access to the Linux toolchain image. To update it,
  build and push [the Dockerfile](../tools/ci/Dockerfile) for Linux x86-64
  under a new tag, then change the image in the pipeline. The container uses
  [Moby's default seccomp profile](../tools/ci/seccomp.json) plus permission
  for `unshare(CLONE_FS)` to isolate the peer thread's umask. Do not run it
  privileged. See [the license](../tools/ci/LICENSE.moby).
- `GITHUB_RELEASE_TOKEN`: only for protected release tags, as described below.

## Tests and caches

`bazel test --config=ci_<platform> //...` runs on each platform. Linux adds
Clippy and formatting checks, including the manual Rust helper targets.
Unix jobs also repeat peer stress at 16/12/16 peers without reusing results.
Windows uses Git Bash and runs host tests through short-temp-path wrappers.
See [native prerequisites](../docs/getting-started.md#build-from-source).

BuildBuddy stores action results, including the standalone OCaml worker.
On a miss Bazel runs the locked opam bootstrap on that host. Linux and macOS
mount only `--repository_cache` on hosted volumes. Windows uses job-local
storage. No job needs another job's build outputs to run its tests.

Each platform verifies a package. Tags produce optimized archives; Linux
also produces one on `main` or `[postmerge]`. `[cpp]` or `[all-platforms]`
adds native Clang smoke checks, `[windows-cpp]` requests them on Windows only,
and `[bench-modes]` publishes Linux Criterion reports as artifacts.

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
