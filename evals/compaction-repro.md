# Reproduce the SELF context audit

**No automatic compaction was due under the recorded policy.** There were no starts, failures, provider overflows or server compactions. The examples below test how a lower threshold would change the decision to summarize. This is the 26-task pilot, not the earlier nine-task sample. The companion [results](native-linux-pilot.md), [paired scores](native-linux-pilot.csv), [selection pins](selection.json) and [control outcomes](pilot-extended-controls.json) use the same IDs.

## Reproduce without credentials, Docker or paid calls

From the repository root, use Python 3.12 and the [development toolchain](../docs/getting-started.md#development). The CSV replay uses only Python. The Rust checks also need the debug workers:

```sh
python3.12 evals/replay_context.py
python3.12 evals/replay_context.py --threshold 96000
cargo xtask build
cargo nt --test protocol pilot_self_compaction_is_opt_in_at_64k
cargo nt compaction
```

The Python check reads the [request CSV](native-linux-context.csv) and paired CSV. It checks 459 input counts and cumulative totals against the numbers actually printed by the harness, session boundaries, deltas, final tool-history comparisons and the absence of compaction. Expect 33 sessions (24 single-step tasks and nine checkpoints on two other tasks), 426 tool calls and no context decreases within a session. `meter_input` and `meter_total` are parsed from the retained harness messages, not calculated from the usage column. Session counters repeat on every row; do not sum those columns. `request` is one-based and restarts per checkpoint.

The Rust test is a **loopback positive and negative control**. It feeds the first measured inputs above 64,000 from t6 and t7 to a fake Responses server, then makes another turn. With defaults, a normal request follows. With `enabled=true` and `threshold_tokens=64000`, an isolated summary request must precede the next normal request and the returned handoff must appear in its input. It uses synthetic history and a one-token retention budget to guarantee a legal cut. It tests the decision path, not the model's voluntary editing or the amount an actual summary would save. The CSV replay simply locates recorded measurements above a cutoff; pre-send estimates can cross earlier or later.

## Where to look

| Pilot ID and task | SELF result | Calls | Peak input | Cumulative input | First measured input >64k |
|---|---|---:|---:|---:|---|
| t6 `vba-userform-port` | failed | 32 | 74,023 | 1,337,877 | #27: 66,223 (previous 63,369) |
| t7 `sglang-qwen-burst` | failed | 55 | 113,591 | 3,922,112 | #22: 65,383 (previous 63,042) |
| t1 `heat-pump-warranty` | passed | 15 | 37,377 | 341,394 | never |

* **t6 — edits are not summaries.** The three edits appended nine screenshots to the original user message. The following requests (#8, #18, #25) each had zero cache hits and wrote 25,347, 47,651 and 57,598 tokens. All 31 tool calls and results remained intact. A prefix change is consistent with the misses, but there was no controlled test of cache savings.
* **t7 — largest prompt.** Input grew monotonically from 624 to 113,591. No transcript edits; all 54 tool calls and results remained. At 96k only t7 crosses, on #38 (96,552). Cumulative input counts repeated history, not simultaneous occupancy.
* **t1 — largest difference between a meter and the next request.** The meter after #6 said 14,742; #7 used 28,541 (+13,799). The reported number was correct for #6. It was not a projection including the new tool output. This is a telemetry lag case, not evidence of compaction failure.
* **t0 `mvcc-lsm-compaction`** refers to a storage-engine task, not the assistant's context. It was the only score disagreement, not one of the high-context cases.

## Why no summary was triggered

1. The pilot used the Rust worker in `self` mode, GPT-6.3-astra, medium, with a fresh home per session. All 33 session policies had `enabled=false`, no fixed threshold, reserve 16,384, recent retention 20,000 and no model override. The external meter capped output at 8,192 per response. It did not supply model metadata to the worker.
2. At the benchmark revision the exact ID was absent from [the built-in window and price tables](../src/session/models.json). [The displayed 272,000](../src/session/metadata.rs) is a fallback; it is not an assertion about provider capacity. The model saw `cost unknown`. Even using that display number as a hypothetical window, a 255,616 trigger would exceed all measured inputs.
3. [The local check](../src/agent/summary.rs) uses a configured or known window, not that display fallback. With no known window and no enabled fixed threshold, [the policy](../src/session/compaction/policy.rs) returns no proactive limit. The check exits **before** estimating prompt size. Overflow recovery remains possible. See `unknown_self_window_does_not_use_display_default_as_a_limit` in [the protocol tests](../tests/protocol/compaction.rs).
4. [Reply handling](../src/agent/reply.rs) saves the measured prefix for [estimation](../src/session/compaction/estimate.rs) only with local compaction enabled. [Tool handling](../src/agent/tools.rs) appends the last measured prompt count, not this estimate. This is separate from the model choosing to edit its transcript. No request log records *why* the model chose not to shorten it.

## SELF integration test in the t7 container (no paid calls)

This tests **voluntary transcript edits**, not the threshold-based summary control above. After downloading the pinned task and building the CLI as below, run `python -m evals.check_self_edit "$OUT/t7"` from the Harbor venv with `aiohttp` installed. The test uses the real adapter, production CLI and task image. It supplies a scripted local Responses server with dummy credentials and disables the task grader. No task solution is attempted.

The script requests a ~24k-character source file listing, then edits just that output in `$FREEHANDS_SESSION/transcript.json` from inside the task container. It checks the next request for the replacement note, unchanged initial messages and the editing tool's result. The usage counts are synthetic (the first is t7's recorded peak). The meter should distinguish that previous measurement from the roughly 6k new tokens. This checks the transport and telemetry, **not** whether a model would decide to edit, or whether editing improves cost or reward.

The Python-compatible SELF prompt leaves transcript edits to the model. It does not force edits at any percentage. The original pilot predates the updated meter; keep those results separate from new runs.

## Optional Docker controls for the pinned tasks

This is **not** required for the offline tests. Use a dedicated Linux Docker host and a fresh private output directory. The example below downloads only t6, t7 and t1. Run each control in a new container. Never mount `.env`, the checkout or previous session directories into a task. Do not commit raw session files.

```bash
# From repo root. Use a recent Docker Compose; the native run used 5.8.1.
set -eu
umask 077
OUT=$(mktemp -d "$HOME/freehands-context.XXXXXX")
python3.12 -m venv "$OUT/venv"
source "$OUT/venv/bin/activate"
python -m pip install 'harbor==0.28.0' aiohttp zstandard
export PYTHONPATH="$PWD"
export CARGO_TARGET_DIR="$OUT/target"
cargo xtask install --no-default-features --root "$OUT/install"
export FREEHANDS_BINARY="$OUT/install/bin/freehands"
python -m unittest evals.test_harbor
python - "$OUT" <<'PY'
import json, pathlib, subprocess, sys
out = pathlib.Path(sys.argv[1])
for t in json.load(open('evals/selection.json'))['suites']['t']['candidates']:
    if t['id'] in ('t1', 't6', 't7'):
        subprocess.run(['harbor','tasks','download',t['task']+'@'+t['ref'],'-o',str(out/'tasks')],check=True)
        (out/t['id']).symlink_to(out/'tasks'/t['task'].split('/')[-1])
PY
python -m evals.check_self_edit "$OUT/t7"
# Stop here for the edit test alone. Change to t7 or t1 for the other cases.
id=t6
task=$(readlink -f "$OUT/$id")
for agent in oracle nop; do
  harbor run -p "$task" -a "$agent" -n 1 -r 0 -o "$OUT/jobs" --job-name "$id-$agent"
done
```

Check `jobs/<id>-<agent>/*/result.json`: require no exception, valid reward, oracle 1 and nop 0. A zero exit code alone isn't enough.

### Optional live trials

**The following commands spend API credits** via a separately configured Responses proxy. Export `OPENAI_BASE_URL` and `FREEHANDS_METER_TOKEN` (a scoped proxy token, **not** the provider key). Set a separate budget before running. Direct Harbor does **not** include the private pilot's request meter, spending guard or output cap. It tests the same task and model, not an identical replay of provider behavior. Use distinct job names and never replace a recorded model score with a diagnostic result.

```bash
# Same shell; choose one of the two modes, or run both for an A/B check.
self_trial() {
  local tag=$1; shift
  harbor run -p "$task" -a evals.harbor_agent:RustAgent -n 1 -r 0 \
    -m openai/gpt-6.3-astra --ak reasoning_effort=medium --ak memory_mode=self --ak tool=bash \
    -o "$OUT/jobs" --job-name "$id-$tag" "$@"
}
self_trial baseline
self_trial forced-threshold --ak compaction_threshold=64000
```

The threshold is opt-in, not a forced summary. A fresh run might finish below the threshold or have no valid cut. The in-container CLI does not inherit the interactive CLI's home configuration. Inspect the summary lifecycle without printing prompts or commands:

```bash
for f in "$OUT/jobs/$id-"{baseline,forced-threshold}/*/agent/rust/sessions/*/events.jsonl; do
  echo "$f"
  jq -r 'select(.kind | startswith("compaction")) | [.kind,.data.reason,.data.tokens_before,.data.estimated_tokens_after] | @tsv' "$f"
done
```

## Regenerate the baseline from private logs

Set `RUN` to the original trial directory. Session traces are under `$RUN/jobs/{t1,t6,t7}-self/*/agent/rust/sessions/*/`. `events.jsonl` is the event stream; `session.json` stores policy; `journal.jsonl` and `transcript.json` are private. With that private run available, regenerate the **baseline** CSV with `python3.12 evals/audit_context.py "$RUN/jobs"`. That exporter requires complete retained meter history; it is not a parser for compacted sessions. No original logs or secrets are needed for the offline replay.
