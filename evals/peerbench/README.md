# PeerBench: concurrent edits to one checkout

Each agent receives a different ticket. All agents edit one working tree, and the grader tests their combined result. Freehands sessions have separate conversations and interpreters in both modes.

| Mode | What shares the checkout |
|---|---|
| `peered` | `freehands exec --peer` processes sharing `FREEHANDS_HOME` for peer discovery |
| `isolated` | `freehands exec` processes with separate homes (unpeered) |
| `codex` | Independent `codex exec` processes |

The runner launches Freehands with `freehands exec --json --sync`, waiting for every agent's `{"ready":true}` before sending tickets and keeping stdin open until the last handoff so early finishers remain visible to peers. See [peering on vs off](../../docs/benchmarks.md#peering-on-vs-off) and [code modes vs Codex](../../docs/benchmarks.md#peerbench) for published results, or run the [scripted smoke test](#scripted-smoke-test) without Docker or model access.

## Docker trials

Follow the [shared setup](../README.md#setup) for the Bazel bundle and `CODEX_VENDOR`. Run as a non-root user with local Docker. Set `IMAGE` to a trusted agent image with Bash, Python 3.10+, Git, GNU tar, runtime libraries and offline task dependencies (the C++ notebook uses its bundled `clang_resources` sysroot, so no host C++ SDK is needed). Do not include secrets, solutions or grader tests. Each group gets six CPUs and 12 GiB of memory.

```bash
# Keep output private and paths short for Unix sockets.
root=$(mktemp -d /tmp/pb-XXXXXX)
```

The [runner](runner.py) uses a local response fixture unless you pass **`--paid`**. Use a new `--output` directory per trial. If Docker blocks `unshare(CLONE_FS)` during peered startup, pass `--seccomp /path/to/profile.json` allowing only `unshare` with `flags == 512`.

For live trials, export `OPENAI_API_KEY` on the host or add [the host login helper](../README.md#optional-host-chatgpt-login). `--ticket-budget` is an estimated USD stop threshold **per agent** (default $2; $8 for the published code-mode matrix). Agents reach the host meter through a local relay with no external network and are not isolated from each other.

## Published matrices

List the groups without running them:

```bash
python -m evals.peerbench.matrix peering    # 5 cases x peered and isolated OCaml
python -m evals.peerbench.matrix code-modes # 3 cases x five peered modes and Codex
```

Prepare the [CooperBench inputs](#cooperbench-pairs) below (and for `code-modes`, clone `bevy_solarik` and `reqwest` under `$root` with [both Rust registries](#three-agent-rust-scenarios)). These commands run **offline probes** (add `--seccomp` if needed, `--tool auto` for Auto mode, `--only methods` to filter, and `--paid` in a new `--output` for live graded runs):

```bash
common=(--sources "$root" --cooperbench "$root/CooperBench" --wheels "$root/wheels"
        --codex "$CODEX_VENDOR" --image "$IMAGE")
rust_inputs=(--rust-image "$RUST_IMAGE" --rust "$(rustc --print sysroot)"
             --surface-registry "$SURFACE_REGISTRY" --middleware-registry "$MIDDLEWARE_REGISTRY")
python -m evals.peerbench.matrix peering "${common[@]}" --output "$root/pairs-probe"
python -m evals.peerbench.matrix code-modes "${common[@]}" "${rust_inputs[@]}" --output "$root/modes-probe"
```

To reproduce the **C++ or Auto subset** without running Chi methods twice (set `mode=auto` for Auto; add `--paid --chatgpt-helper "$helper"` for live trials):

```bash
mode=cpp
pb=(python -m evals.peerbench.matrix)
"${pb[@]}" peering --tool "$mode" "${common[@]}" --only groupby patterns translation cleanup --output "$root/$mode-pairs"
"${pb[@]}" peering --tool "$mode" "${common[@]}" --only methods --ticket-budget 8 --output "$root/$mode-methods"
"${pb[@]}" code-modes --tool "$mode" "${common[@]}" "${rust_inputs[@]}" --only surface middleware --output "$root/$mode-rust"
```

## CooperBench pairs

Two agents each receive one feature description from the [pinned dataset](https://github.com/cooperbench/CooperBench/tree/5dc92519f5970f441063af6370fd46c52fc7cb6f/dataset) ([case definitions](cooper.py)). CooperBench's `test_solo` grades the final shared-checkout patch against both features.

Use an agent image with Python, pytest, pytest-mock, MarkupSafe, Babel, Go and gofmt. Prepare sources, verify controls, and probe one pair:

```bash
python -m pip install 'cooperbench==0.0.29'
git clone https://github.com/cooperbench/CooperBench "$root/CooperBench"
git -C "$root/CooperBench" checkout 5dc92519f5970f441063af6370fd46c52fc7cb6f
for repo in pallets/jinja pallets/click go-chi/chi; do
    git clone --no-checkout "https://github.com/$repo.git" "$root/${repo#*/}"
done
pip download --only-binary=:all: -d "$root/wheels" flit_core==3.12.0 setuptools==79.0.1 wheel==0.45.1
for tag in pallets-jinja:task1465 pallets-jinja:task1559 pallets-click:task2800 go-chi:task27 go-chi:task56; do
    docker pull "akhatua/cooperbench-$tag"
done
cooper=(python -m evals.peerbench.cooper)
inputs=(--cooperbench "$root/CooperBench" --wheels "$root/wheels")
for c in groupby patterns cleanup translation methods; do
    "${cooper[@]}" check "$c" "${inputs[@]}" || exit 1
done
box=(--image "$IMAGE" --codex "$CODEX_VENDOR" --sources "$root")
"${cooper[@]}" peered groupby "${inputs[@]}" "${box[@]}" --output "$root/probe"
```

Add `--paid` in a new `--output` for a live graded trial (writes `score.json`), or regrade offline with `"${cooper[@]}" grade groupby "${inputs[@]}" --image "$IMAGE" --output "$root/run"`. For a peering comparison, repeat with `isolated` using identical binary, tool, budget, model and auth route.

## Three-agent Rust scenarios

Each [scenario](scenarios.py) defines a shared contract and three tickets. [Hidden checks](graders/) run in a separate container.

| Scenario | Base and reference | Joint behavior |
|---|---|---|
| `surface` | [Solari](https://github.com/zachgrayio/bevy_solarik/compare/1732b74...08a4e1a) | Only a matching successful Vulkan presentation may resume frame generation after resize. |
| `middleware` | [Reqwest](https://github.com/seanmonstar/reqwest/compare/54b6022...b7c3712) | Retry just the failed redirect hop, ignore its discarded cookie and decode the final response. |

Use an image with a C compiler, linker and dev libraries compatible with the mounted Rust toolchain. Populate a dedicated Cargo `registry/` from disposable copies of both revisions (`cargo fetch --target x86_64-unknown-linux-gnu`; include Tower `retry` and `tower-http` `decompression-gzip` for Reqwest and freeze the cache).

```bash
rust=(python -m evals.peerbench.runner)
box=(--scenario surface --image "$IMAGE" --rust "$(rustc --print sysroot)" --registry "$REGISTRY")
"${rust[@]}" peered "$SOURCE" "${box[@]}" --codex "$CODEX_VENDOR" --output "$root/probe-surface"
# Grade the positive control offline.
git -C "$SOURCE" archive -o "$root/reference.tar" 08a4e1a
"${rust[@]}" grade "$root/reference.tar" "${box[@]}"
```

Add `--paid` in a new output directory for a live trial and grade `final.tar`. Solari's reference passes 4/4 on a no-op GPU backend; Reqwest's reference passes 3/4 (4/4 only if `src/retry.rs` drops `self.retry_cnt > 0 &&` on a disposable copy of `b7c3712`—neither runner nor grader patches candidates).

## Scripted smoke test

With the installed CLI and OCaml provider, the [smoke driver](smoke/__main__.py) runs locally on loopback against temporary `urllib3` clones:

```bash
python -m pip install 'websockets>=14,<18'
work=$(mktemp -d)
git clone --depth 1 --branch 2.5.0 https://github.com/urllib3/urllib3.git "$work/urllib3"
python -m evals.peerbench.smoke "$work/urllib3" --all-orders
```

Three `freehands exec` processes modify the same `Retry` implementation: concurrent unpeered writes overwrite each other, while peering rejects stale edits so the script rereads and reapplies them.
