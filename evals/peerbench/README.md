# PeerBench: concurrent edits to one checkout

Each agent receives a different ticket. All agents edit one working tree, and the grader tests their combined result. Freehands sessions have separate conversations and interpreters in both modes.

| Mode | What shares the checkout |
|---|---|
| `peered` | `freehands exec --peer` processes sharing `FREEHANDS_HOME` for peer discovery |
| `isolated` | `freehands exec` processes with separate homes (unpeered) |
| `codex` | Independent `codex exec` processes |

The runner uses `freehands exec --json --sync` for both Freehands arms. Each process prints `{"ready":true}` after setup and, if peered, workspace registration. Once all are ready, the runner sends each ticket as one JSON string line on stdin. It records the normal JSON result (or `{"failed":true}` on a turn error) and closes stdin only after the last handoff. This keeps early finishers visible to their peers. Ordinary `exec --json` needs no handshake.

The original Freehands runs used ACP. C++ and Auto used synchronized `exec`. Compare new runs using the same launcher on both sides. See the [peering comparison](../../docs/peering.md#benchmark-details) and [code modes vs Codex](../../docs/benchmarks.md#peerbench) for results. Use the [scripted smoke test](#scripted-smoke-test) to check stale writes without Docker or model access.

## Docker trials

Follow the [shared setup](../README.md#setup) for the installed CLI and `CODEX_VENDOR`. Run as a non-root user with local Docker. Set `IMAGE` to a trusted, preloaded agent image with Bash, Python 3.10+, Git, GNU tar, runtime libraries and the offline dependencies for your case. For C++, include standard library development headers (e.g. `g++`); the harness mounts the bundled Clang headers read-only. Do not include secrets, solutions or grader tests. Each group gets six CPUs and 12 GiB of memory.

```bash
# Keep output private and paths short for Unix sockets.
root=$(mktemp -d /tmp/pb-XXXXXX)
```

The [runner](runner.py) uses a local response fixture unless you pass **`--paid`**. Probes check startup, tool selection and peer visibility; they do not produce a candidate. Use a new `--output` directory per trial.

If peered startup fails during workspace registration, check whether Docker blocks `unshare(CLONE_FS)`. The Linux peer worker uses it in every code mode. If needed, add `--seccomp /path/to/profile.json` to the `box` arguments below. Use a reviewed profile allowing only that additional call (`flags == 512`); keep the other restrictions in place.

For live trials, set `OPENAI_API_KEY` on the host or add [the host login helper](../README.md#optional-host-chatgpt-login). `--ticket-budget` is an estimated USD stop threshold **per agent**, not a hard cap. It defaults to $2. The published code-mode comparison used $8. Agents can reach the host meter through a local relay but have no external network. They are not isolated from each other.

## Published matrices

The [matrix launcher](matrix.py) lists the groups without running them:

```bash
python -m evals.peerbench.matrix peering    # 5 cases x peered and isolated OCaml
python -m evals.peerbench.matrix code-modes # 3 cases x five peered modes and Codex
```

Prepare the [CooperBench inputs](#cooperbench-pairs) below. For `code-modes`, also clone `bevy_solarik` and `reqwest` under `$root` and prepare [both Rust registries](#three-agent-rust-scenarios). The following commands run **offline probes**. Add `--seccomp` to `common` if needed.

```bash
common=(--sources "$root" --cooperbench "$root/CooperBench" --wheels "$root/wheels"
        --codex "$CODEX_VENDOR" --image "$IMAGE")
rust_inputs=(--rust-image "$RUST_IMAGE" --rust "$(rustc --print sysroot)"
             --surface-registry "$SURFACE_REGISTRY" --middleware-registry "$MIDDLEWARE_REGISTRY")
python -m evals.peerbench.matrix peering "${common[@]}" --output "$root/pairs-probe"
python -m evals.peerbench.matrix code-modes "${common[@]}" "${rust_inputs[@]}" --output "$root/modes-probe"
```

Use `--tool auto` to give each Freehands agent all six providers (requires the C++ headers above). Use `--only methods` to restrict either preset to Chi methods. For **live trials**, choose a new `--output` and add `--paid`. Live runs grade each group and write `results.csv`. If a batch fails, check the individual logs before continuing.

The OCaml pairs used the API route ($2 per ticket, 8,192 output tokens per response or 2,048 for groupby). The code-mode comparison used `--chatgpt-helper "$helper"` ($8 per ticket). These are per-agent thresholds, not a shared spending cap.

To reproduce the **C++ or Auto subset** without running Chi methods twice, use these three plans. Set `mode=auto` for Auto. They are offline probes unless you add `--paid --chatgpt-helper "$helper"` to each. Both Chi methods arms use the same $8 threshold. The peered result also supplies the Chi row in the code-mode comparison.

```bash
mode=cpp
pb=(python -m evals.peerbench.matrix)
"${pb[@]}" peering --tool "$mode" "${common[@]}" --only groupby patterns translation cleanup --output "$root/$mode-pairs"
"${pb[@]}" peering --tool "$mode" "${common[@]}" --only methods --ticket-budget 8 --output "$root/$mode-methods"
"${pb[@]}" code-modes --tool "$mode" "${common[@]}" "${rust_inputs[@]}" --only surface middleware --output "$root/$mode-rust"
```

## CooperBench pairs

Two agents each receive one feature description from the [pinned dataset](https://github.com/cooperbench/CooperBench/tree/5dc92519f5970f441063af6370fd46c52fc7cb6f/dataset). The [case definitions](cooper.py) pin project revisions and feature IDs. CooperBench's `test_solo` grades one patch against both features. Here that patch comes from the final shared checkout, not a solo agent or a merge of private branches.

Use an agent image with Python, pytest, pytest-mock, MarkupSafe, Babel, Go and gofmt. The upstream grader uses separate images. Prepare the sources, check that both features fail on the base and pass on `combined.patch`, then probe one pair:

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

For a **paid** trial, use the same inputs. The runner grades the final patch automatically and writes `score.json` with both feature results, time to the last handoff, total model calls and estimated cost.

```bash
"${cooper[@]}" peered groupby "${inputs[@]}" "${box[@]}" --output "$root/run" --paid
# Regrade without model calls:
"${cooper[@]}" grade groupby "${inputs[@]}" --image "$IMAGE" --output "$root/run"
```

For a peering comparison, repeat with `isolated` in a new directory. Keep the binary, tool, budget, model and auth route fixed.

## Three-agent Rust scenarios

Each [scenario](scenarios.py) defines a common interface contract and three tickets. Pass `--scenario` to both the trial and grader. The [hidden checks](graders/) run in a separate container, never in the agents' checkout.

| Scenario | Base and reference | Joint behavior |
|---|---|---|
| `surface` | [Solari](https://github.com/zachgrayio/bevy_solarik/compare/1732b74...08a4e1a) | Only a matching successful Vulkan presentation may resume frame generation after resize. |
| `middleware` | [Reqwest](https://github.com/seanmonstar/reqwest/compare/54b6022...b7c3712) | Retry just the failed redirect hop, ignore its discarded cookie and decode the final response. |

Use an image with a C compiler, linker and development libraries compatible with the mounted Rust toolchain. Set `SOURCE` to a local project clone and `REGISTRY` to a dedicated Cargo `registry/`, not a home containing credentials. Populate it from disposable copies of both revisions with `cargo fetch --target x86_64-unknown-linux-gnu`. For Reqwest, include Tower `retry` and tower-http `decompression-gzip` in the cache. Freeze the cache across runs because Reqwest has no lockfile here.

```bash
rust=(python -m evals.peerbench.runner)
box=(--scenario surface --image "$IMAGE" --rust "$(rustc --print sysroot)" --registry "$REGISTRY")
"${rust[@]}" peered "$SOURCE" "${box[@]}" --codex "$CODEX_VENDOR" --output "$root/probe-surface"
# Grade the positive control offline.
git -C "$SOURCE" archive -o "$root/reference.tar" 08a4e1a
"${rust[@]}" grade "$root/reference.tar" "${box[@]}"
```

For a **paid** trial, add `--paid` and choose a new output path. Grade `final.tar` instead of the reference. Handoff snapshots and `interrupted.tar` are diagnostic only. Report a joint build failure separately from failed assertions.

- Solari's reference passes 4/4 using a no-op GPU backend. This checks registered callbacks, not a native driver.
- Reqwest's reference passes 3/4. For a 4/4 positive control only, replace `if self.retry_cnt > 0 && !self.scope.applies_to(req)` with `if !self.scope.applies_to(req)` in `src/retry.rs` on a disposable copy of `b7c3712`. Archive that copy. Neither runner nor grader patches candidates.

## Scripted smoke test

With the installed CLI and OCaml provider, use a trusted urllib3 checkout. After setup the [driver](smoke/__main__.py) runs entirely on loopback in temporary clones.

```bash
python -m pip install 'websockets>=14,<18'
work=$(mktemp -d)
git clone --depth 1 --branch 2.5.0 https://github.com/urllib3/urllib3.git "$work/urllib3"
python -m evals.peerbench.smoke "$work/urllib3" --all-orders
```

Three `freehands exec` processes modify the same `Retry` implementation. With sequential reads all features survive. When all read before any write, the last unpeered write overwrites the others. Peering rejects two stale edits, and the script rereads and reapplies them. This tests a controlled schedule, not model performance.
