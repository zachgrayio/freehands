# PeerBench: concurrent edits to one checkout

Each participant gets one ticket and edits the same working tree as the other participants in its group. The grader checks the combined result. Sessions never share notebook bindings or model conversations.

| Experiment | Participants | What it tests |
|---|---:|---|
| [Scripted smoke test](#run-the-offline-smoke-test) | 3 | Whether a stale proposal can overwrite an earlier change under a controlled schedule |
| [Solari DLSS-G](#scenario-002-live-solari-dlss-g-repairs) | 3 | Whether changes to the same render loop work together |
| [Cross-component scenarios](#scenarios-003-to-005-cross-component-changes) | 3 | Whether independently implemented interfaces compose correctly |
| [CooperBench](#cooperbench-shared-checkout-pilot) | 2 | Whether both features pass their upstream tests on the final shared patch |

The Docker runners support `peered` (shared Freehands home), `isolated` (separate Freehands homes) and `codex` (independent Codex processes). **Isolated still means a shared checkout.** Without `--paid`, these runners use a scripted fixture. Live runs consume API credits or subscription quota.

For measurements, see the [same-build peering comparison](../../docs/peering.md#peering-benchmark) and [four code modes vs Codex](../../docs/benchmarks.md#peerbench). The first pilots below are historical runs, not additional repetitions of those comparisons.

## Scenario 001: urllib3 Retry

Three independent tickets change
[`Retry` in urllib3 2.5.0](https://github.com/urllib3/urllib3/blob/aaab4eccc10c965897540b21e15f11859d0b62e7/src/urllib3/util/retry.py).
Each agent gets the common instructions and one ticket from [retry.py](retry.py):

- `cap`: bound Retry-After delays without changing exponential backoff.
- `sleeper`: inject a function to replace real sleeps.
- `observer`: report the actual delay and its source immediately before sleeping.

Each feature needs to survive copying a policy via `new()` and `increment()`.
They share the constructor and copy logic, and the observer and sleeper must
agree on what actually happened. For example, a 90-second Retry-After with a
2-second cap must notify the observer once with `(2, 'retry-after')` **before**
the custom sleeper gets `2`. Backoff on that same policy stays uncapped.

## Run the offline smoke test

With the [Harbor pilot environment](../README.md) installed, `python -m unittest evals.test_peerbench` checks launch options, credential handling and budget
stops without Docker or live inference. The scripted test below also runs the
real CLI and OCaml provider.

From the Freehands repository root, using Python 3.11+ and Git:

```bash
work=$(mktemp -d)
cargo xtask install --no-default-features --root "$work/install"
export FREEHANDS_BINARY="$work/install/bin/freehands"
git clone --depth 1 --branch 2.5.0 https://github.com/urllib3/urllib3.git "$work/urllib3"
python -m venv "$work/venv"
"$work/venv/bin/python" -m pip install 'websockets>=14,<18'
"$work/venv/bin/python" -m evals.peerbench.smoke "$work/urllib3" --binary "$FREEHANDS_BINARY" --all-orders
```

After setup the test needs no external network, model credentials or Docker.
Omit `--all-orders` for one write order in all three modes. Each trial uses a
fresh temporary clone at the pinned revision and generates the version module
normally created by hatch-vcs. The original checkout is never edited.

This is a **scripted coordination test, not a model leaderboard**. Three real
`freehands acp` processes run independent OCaml workers. A loopback
Responses fixture supplies [known edits](reference.py) based on a prior read.
In the two concurrent modes, the driver waits until all three reads are complete
and all three next requests have started, then releases the writes in a known
order. Even though the writes don't overlap in time, two proposals are stale.
The same script in every mode rereads and reapplies its change only on an
explicit stale-write rejection. A rejected edit must leave the file unchanged.

| Mode | When each session reads | Freehands homes | Expected final state |
|---|---|---|---|
| Sequential | After its predecessor finishes | Separate | All three features, no conflicts |
| Unpeered | Before any writes | Separate | Only the last feature survives |
| Peered | Before any writes | Shared | All three survive, two stale edits rejected |

All modes share **one working directory per trial**. Separate homes isolate
peer discovery without turning off snapshots or changing the `editing` schema.
The driver keeps all sessions alive until the last edit.

[verify.py](verify.py) runs in a fresh interpreter before edits, after each
agent finishes, and at the end. It mocks time and tests public behavior, not
source layout. It checks selected regressions, not the whole upstream suite.
Each JSON output line contains the intermediate scores (`snapshots`), final
scores, stale rejections (`conflicts`), features passing at handoff but failing
at the end (`lost`), and whether every final check passed (`joint`). The smoke
command checks the expected outcomes, including the negative control.

### Limits of the scripted schedule

The fixture deliberately constructs a lost-update schedule. It does not measure
how often models produce stale writes, declare edits correctly, or coordinate
through plans. For a live comparison, run three Codex processes, three isolated-
home Freehands processes, and three shared-home Freehands processes in separate
fresh **sandboxed** trials. Use the same tickets, model, effort and budgets.
Start simultaneously, but let the models choose edits and timing. Keep reference
edits and grading code outside the agents' checkout. Grade captured snapshots
in isolated verifiers, not on the host. Compare joint success, lost features,
wall time and total cost across repeated trials. Don't use the host smoke driver
with untrusted code or model-generated responses.

## Scenario 002: live Solari DLSS-G repairs

Three simultaneous agents edit the **same** checkout of
[bevy_solarik at c6ffdc7](https://github.com/zachgrayio/bevy_solarik/tree/c6ffdc7).
Each sees the common instructions and just one [ticket](solarik.py):

| Ticket | Historical work | Acceptance check |
|---|---|---|
| `options` | `3a5fe79` | Refresh applied options on resolution/format changes; retry a failed update. |
| `resize` | `7a33bc8`, `61a3724`, `f879dca` | Turn off generation before swapchain replacement and pause for 30 frames. |
| `views` | `bd39d5c` | Reuse the first result per frame, including disabled frames. |

All three change `Streamline` and `record_frame`. The joint test renders **two
views per frame** after a simulated resize. Counting views instead of frames
would truncate the cooldown to 15 frames. The base archive gets one Cargo.lock
repair for an existing path dependency, not any of the later Rust changes.

### Prepare a Docker trial

Use the Linux x86-64 Harbor pilot environment described in [the Harbor guide](../README.md#run-the-26-native-pairs-at-high-effort),
the headless `cargo xtask install` distribution shown above, and the same
pinned Codex 0.178.0 distribution. Set `PILOT_CODEX` to that guide's `CODEX_VENDOR` directory, `IMAGE` to the local image name and `REGISTRY` to the Cargo `registry/` directory for Rust scenarios. For both `solarik_pilot` and `cooper`,
select the installed CLI via `--binary` or `FREEHANDS_BINARY` and pass
`--tool NAME` to select a bundled code mode (default `ocaml`). The container
gets the CLI and only the selected provider's manifest and worker, not the
whole install directory. The runner records their hashes, checks the worker
before timing, and verifies that requests advertise the selected tool.
Run as a non-root user with local Docker. Use a trusted, preloaded Linux image
with Python 3.10+, Git, GNU tar, a C compiler, linker and development libraries
compatible with the mounted Rust toolchain. Don't include secrets or solutions.
The pilot used Rust 1.100.1. Use a dedicated, populated Cargo registry; `cargo
fetch` from a disposable baseline checkout with a fresh `CARGO_HOME` prepares
it (allow Cargo to reconcile the missing lockfile entry). Mount only its
`registry/`, not a Cargo home containing credentials.

```bash
# From the Freehands root. SOLARIK points to a clone containing c6ffdc7.
box=(--image "$IMAGE" --rust "$(rustc --print sysroot)" --registry "$REGISTRY")
python -m evals.peerbench.solarik_pilot peered "$SOLARIK" "${box[@]}" \
  --codex "$PILOT_CODEX" --output /tmp/pb-probe
```

Use a fresh output directory with a short absolute path (Unix sockets).
Repeat with `isolated` and `codex`. Default probes are offline and send a
canned response; they check the baseline crate tests, request format and peer
visibility, **not** task performance. Some Docker profiles block the OCaml
worker's `unshare(CLONE_FS)`; in that case use `--seccomp` with a reviewed
profile allowing that specific call (`flags == 512`) in addition to the
standard profile. Keep other restrictions in place.

### Run a live trial

For live work add **`--paid`**, set `OPENAI_API_KEY` in the host environment,
and select another unused output directory. The existing [meter](../pilot_meter.py)
stops before the next request after $2 per agent by default. Set
`--ticket-budget USD` to change this threshold **per participant**. This is
not a hard dollar cap or a shared budget across simultaneous agents. Only
short-lived proxy tokens enter the container. Network is disabled; a loopback
relay connects to each agent's metered host socket. Agents sharing a container
are not isolated from one another. Keep output private.

Alternatively, both `solarik_pilot` and `cooper` accept
`--paid --chatgpt-helper "$helper"` for `peered`, `isolated` and `codex` text
trials. Follow the [host login setup](../README.md#optional-host-chatgpt-login).
Neither the host helper nor the login directory is mounted into Docker. This
uses shared subscription quota with **no API-key fallback**. The same per-agent
threshold is applied to API-equivalent usage, not actual charges. The plan
has no per-response output cap. Use the same route for timing comparisons.
`run.json` records the auth route and, for plan runs, the helper hash.

`peered` and `isolated` both use three ACP processes with the selected code mode. Only
`peered` shares the Freehands home. `codex` uses three Codex exec processes.
The runner releases the three prompts together. It saves prompts, events,
usage, elapsed seconds, handoff archives and the final tree. Handoffs are
best-effort snapshots while other agents may still be editing, not atomic
commits. Don't score interrupted runs or missing usage as model failures.

### Grade a saved tree

Set `RUN` to the completed trial directory. Use the same `box` options as the trial.

```bash
# Grade final.tar, any individual handoff, or a control archive offline.
python -m evals.peerbench.solarik_pilot grade "$RUN/final.tar" "${box[@]}"
git -C "$SOLARIK" archive -o /tmp/pb-reference.tar bd39d5c
python -m evals.peerbench.solarik_pilot grade /tmp/pb-reference.tar "${box[@]}"
```

[Grading](verify_solarik.py) injects [four Rust tests](solarik_checks.rs) only
in a separate disposable container. They call the real `record_frame` using
wgpu's no-op backend, stub SDK functions and the registered Vulkan callback.
Expect 0/4 on `source.tar` and 4/4 on `bd39d5c`. A changed private initializer
or hook layout may require adapting the fixture: check compilation errors
before assigning a score. Inspect the actual hook location in the diff as well.
This does not test the native driver, GPU performance, the full Bevy workspace
or actual swapchain recreation.

### First live pilot (one run per arm)

GPT-6.3-Astra high, natural timing. Costs sum all three agent ledgers. Time is
from group startup through the last ticket, excluding image preparation and
independent grading. These runs used a prewarmed baseline and the original
local driver, before packaging the standalone CLI above.

| Arm | Hidden checks | Model calls | Time | Estimated USD |
|---|---:|---:|---:|---:|
| Freehands peered | 4/4 | 100 | 210 s | 2.81 |
| Freehands isolated | 4/4 | 69 | 189 s | 2.43 |
| Codex | 4/4 | 59 | 106 s | 2.47 |

There was no final correctness advantage for peering in this sample. The first
peered handoff didn't compile while the resize hook was partially wired; the
next handoff and final tree passed. This is transient breakage, not lost work.

## Scenarios 003 to 005: cross-component changes

These use the same three-agent Docker runner, not the scripted urllib3 driver.
Each group receives a short shared interface contract and three different
[tickets](scenarios.py). The groups must build one working system; the runner
doesn't give agents any historical patches, verifier files, or other tickets.

| `--scenario` | Source to reference | Concurrent tickets | Combined behavior |
|---|---|---|---|
| `surface` | [Solari](https://github.com/zachgrayio/bevy_solarik/compare/1732b74...08a4e1a) | Vulkan surface identity and callbacks; pause leases; Streamline frame and present handling | Issue two resize epochs, drop the last lease and deliver stale events. Only the latest matching successful presentation may resume generation. |
| `streams` | [urllib3](https://github.com/urllib3/urllib3/compare/2.5.0...d9f9b0ad) | Incremental gzip/deflate; mixed reads and caching; chunked and streaming iteration | Mix `read`, `read1`, `readinto` and `stream` across concatenated gzip members. Return every decoded byte exactly once, without eagerly buffering a full member. |
| `middleware` | [reqwest](https://github.com/seanmonstar/reqwest/compare/54b6022...b7c3712) | Scoped Tower retries; per-hop cookie service; final-response gzip decoding | A loopback redirect returns a 503 then a gzipped 200. Replay just the second hop, ignore the discarded cookie and preserve the final URL. |

### Run a cross-component trial

Use the same image and controls as scenario 002. Pass `--scenario` to **both**
trial and grade (the default remains `dlss`). For example, with a local urllib3
clone and no Rust mounts:

```bash
python -m evals.peerbench.solarik_pilot peered "$URLLIB3" --scenario streams \
  --image "$IMAGE" --codex "$PILOT_CODEX" --output /tmp/pb-streams
# Offline positive control; the default probe doesn't generate a candidate.
git -C "$URLLIB3" archive -o /tmp/pb-streams/reference.tar d9f9b0ad
python -m evals.peerbench.solarik_pilot grade /tmp/pb-streams/reference.tar \
  --scenario streams --image "$IMAGE"
```

For `surface` use the Solari registry and toolchain. For `middleware` use a
separate registry populated with `cargo fetch --target x86_64-unknown-linux-gnu`
from both specified revisions. Include `retry` on `tower` and `decompression-gzip`
on `tower-http` when preparing the cache. That preparation is **not** part of
the starting tree. Reqwest does not ship a lockfile here, so reuse the same
frozen offline registry across arms (pilot: tower-http 0.6.11). Use the same
`--rust` and `--registry` options for grading as for launch. Only `--paid`
trials call a provider. Use a fresh directory per mode and trial.

### Calibration, not agent scores

- [Surface](surface_checks.rs): `1732b74` lacks the required APIs; `08a4e1a`
  passes 4/4. Only that exact historical runtime needs an extra command encoder
  and placeholder native format on the no-op backend. The verifier invokes the
  registered callbacks; inspect actual driver call sites separately.
- [Streaming](verify_streams.py): 2.5.0 passes 0/4; `d9f9b0ad` passes 4/4.
  Uses stdlib HTTP framing over in-memory bytes. No server or pytest needed.
- [Middleware](middleware_checks.rs): `54b6022` lacks the retry APIs. Unmodified
  `b7c3712` passes **3/4**. In `src/retry.rs`, `Policy::clone_request` checks
  scope only when `self.retry_cnt > 0`, so the first out-of-scope retry slips
  through. For the **4/4** positive control only, export `b7c3712` to a separate
  directory, replace `if self.retry_cnt > 0 && !self.scope.applies_to(req)` with
  `if !self.scope.applies_to(req)` and archive the directory contents. Neither
  the runner nor grader applies that change. Inspect the service layering in
  the diff as well as the observable behavior.

The Rust integration checks require the new public APIs. A missing API can
prevent the entire verifier from compiling. Report that as a joint build
failure, not four independent failed assertions. These checks don't replace
a full upstream suite, real GPU testing or repeated trials across schedules.

### First live comparison of scenarios 003 to 005

[Metered results](pilot.csv) from one concurrent group per mode and scenario,
GPT-6.3-Astra high, Codex 0.178.0 and Freehands ACP/OCaml. For each scenario
all three groups ran concurrently in separate containers. All 27 agents started;
20 finished normally. The nine groups used **$41.73** in estimated API spend,
including the incomplete trials. All usage ledgers reconciled.

| Scenario | Peered Freehands | Isolated Freehands | Codex |
|---|---|---|---|
| Surface | 4/4 | 4/4 | 4/4 (interrupted) |
| Streams | 4/4 (handoff only) | 4/4 | 4/4 |
| Middleware | 4/4 (interrupted) | Build failed (interrupted) | 4/4 (interrupted) |

Only `final.tar` grades are completed runs. The other checks are **diagnostics**,
not scores. The peered streams group stopped when `reads` crossed $2. Only the
previous `codecs.tar` handoff survived. After that run the launcher preserved
`interrupted.tar` on failure and let other agents finish after a fully metered
budget stop. Such groups still exit nonzero. The threshold, tickets and grading
checks did not change. Isolated middleware's retry agent hit the 32,768 output
limit on its fifth request before implementing the retry API. No retries or
budget increases were used. With only four completed groups, this pilot does
not establish a comparative success rate.

## CooperBench shared-checkout pilot

Two concurrent sessions get one upstream feature each on the same working tree. All three modes use the PeerBench container, start barrier, host meter and default $2 per-agent stop threshold. There are no solo agents, private branches or post-hoc merges. Only feature descriptions enter the agent prompts.

The [pinned dataset](https://github.com/cooperbench/CooperBench/tree/5dc92519f5970f441063af6370fd46c52fc7cb6f/dataset)
provides the tickets, hidden tests, and resolved controls. The official Python
package runs its own Docker images and `runner.sh` scripts. Its `test_solo`
function grades **one patch against both features**: the single patch is the
combined result of two concurrent agents, not a solo run. We constrain Docker's
launch options to keep those graders offline; only an offline wheel cache is
mounted read-only. The agent snapshots are diffed in a separate container so
new files are included. `cooperbench.json` contains raw upstream test results;
`score.json` records the agent mode, feature IDs, both-pass result, model calls,
estimated cost and time until both agents completed. Keep raw artifacts private.

### Check the graders and run an offline probe

Use the [Linux pilot setup](#prepare-a-docker-trial) and a dedicated Python 3.12 environment:

```bash
pip install 'cooperbench==0.0.29' 'harbor==0.28.0' aiohttp zstandard
# Use a fresh private path outside the checkout, short enough for Unix sockets.
root=$(mktemp -d /tmp/pcb-XXXXXX)
git clone https://github.com/cooperbench/CooperBench "$root/CooperBench"
git -C "$root/CooperBench" checkout 5dc92519f5970f441063af6370fd46c52fc7cb6f
for repo in pallets/jinja pallets/click go-chi/chi; do
    git clone --no-checkout "https://github.com/$repo.git" "$root/${repo#*/}"
done
pip download --only-binary=:all: -d "$root/wheels" flit_core==3.12.0 setuptools==79.0.1 wheel==0.45.1
for tag in pallets-jinja:task1465 pallets-jinja:task1559 pallets-click:task2800 go-chi:task27 go-chi:task56; do
    docker pull "akhatua/cooperbench-$tag"
done
pilot=(python -m evals.peerbench.cooper)
inputs=(--cooperbench "$root/CooperBench" --wheels "$root/wheels")
for c in groupby patterns cleanup translation methods; do
    "${pilot[@]}" check "$c" "${inputs[@]}" || exit 1
done
# IMAGE is the local agent image, NOT the grader image. Add --seccomp as above if needed.
box=(--image "$IMAGE" --codex "$PILOT_CODEX" --sources "$root")
"${pilot[@]}" peered groupby "${inputs[@]}" "${box[@]}" --output "$root/probe"
```

### Run and grade a live pair

**This uses API credits or subscription quota.** Set `OPENAI_API_KEY` on the host or add `--chatgpt-helper "$helper"` to the trial command. Use the same shell and inputs as the offline probe.

```bash
"${pilot[@]}" peered groupby "${inputs[@]}" "${box[@]}" --output "$root/run" --paid
# Regrade a completed run without model calls:
"${pilot[@]}" grade groupby "${inputs[@]}" --image "$IMAGE" --output "$root/run"
```

The preloaded agent image needs Bash, Git, GNU tar, working Freehands/Codex
runtime dependencies, and offline test tools on PATH. The pilot used Ubuntu
22.04 with Python 3.10, pytest 8.3.5, pytest-mock 3.14.0, MarkupSafe 2.1.5,
Babel 2.16.0, and Go 1.21.5 (`go` and `gofmt` in `/usr/local/bin`). The
`check` command verifies both features fail on a base with only an inert
marker file (Git rejects empty patches), then both pass on `combined.patch`.

For a peering comparison, use `peered` and `isolated` with identical `--tool`,
ticket budget, model and auth route. Both modes share the project files. Only
`peered` shares the Freehands home. Use distinct output directories for each
run. For the historical comparison and its limitations, see the
[peering benchmark](../../docs/peering.md#peering-benchmark) and
[per-run measurements](peering-v10.csv).

### First CooperBench pilot results

One execution per arm on five pairs chosen for mutual reference-patch conflicts.
GPT-6.3-Astra high, six CPUs per two-agent group. Both arms ran concurrently in
separate containers. All ten Freehands sessions received peer information.

| Case | CooperBench pool, features | Peered Freehands | Codex |
|---|---|---:|---:|
| groupby | Jinja 1465, 2 + 8 | 2/2 | 2/2 |
| patterns | Chi 27, 1 + 2 | 2/2 | 2/2 |
| cleanup | Click 2800, 2 + 3 | 2/2 | 2/2 |
| translation | Jinja 1559, 1 + 2 | 2/2 | 2/2 |
| methods | Chi 56, 1 + 5 | 1/2 | interrupted: budget |

On the four completed comparisons, both configurations passed all eight checks and used
111 model calls each. Summed group time and estimated cost: Freehands 433.82 s
and $3.81; Codex 363.68 s and $4.47. Chi 56 required separate `Allow` header
values rather than one comma-delimited value. Codex's interrupted run does not
count as a failure. This shared-checkout pilot is not a leaderboard submission:
CooperBench's standard cooperative agents work on separate patches. This small
sample does not isolate the causal effect of peering.
