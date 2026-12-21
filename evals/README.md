# Single-agent evaluations with Harbor

| Goal | Where to start |
|---|---|
| Compare the four bundled modes with Codex | [16-task results](../docs/benchmarks.md#single-agent-tasks) and [trial data](code-modes.csv) |
| Evaluate concurrent edits to one checkout | [PeerBench](peerbench/README.md) |
| Inspect earlier runs without model access | [26-task pilot](native-linux-pilot.md), [paired deltas](#reproduce-the-measured-deltas-offline) and [context audit](compaction-repro.md) |
| Check a new build | [Preflight](#run-the-26-native-pairs-at-high-effort) and [offline provider checks](#check-the-installed-code-modes) |
| Review older datasets | [Nine-task comparison](#legacy-nine-task-comparison) and [release inventory](#five-benchmark-release-audit-2026-12-16) |

The 16-task comparison and the 26-task pilot use different selections. The runner below targets the **26 retained tasks**, not the 16-task matrix. Keep raw trial directories private. They can contain commands, prompts, credentials and model output.

## How the adapter works

[The Harbor 0.28 adapter](harbor_agent.py) installs the production `freehands` executable, the selected provider and its manifest in the task image and runs `freehands exec --json` as the task user, once per checkpoint. As with `codex exec`, the prompt is passed on stdin. The CLI owns model requests, workspace discovery, tools, memory and logs. No host tool worker, private runner or transcript synchronization is involved. OCaml is the default. `--ak tool=NAME` selects a bundled [code mode](../docs/collaborative-notebooks.md) and `--ak max_turns=N` overrides the 1,000-step limit.

To compare serial and parallel reads, set `FREEHANDS_PARALLEL_READS=1` or `FREEHANDS_PARALLEL_READS=4` (default for providers with `inspect`) before starting Harbor. The agent argument `max_parallel_reads` overrides the environment. Changing the limit does not change the selected tool schema or prompt.

## Run the 26 native pairs at high effort

`python -m evals.run_pilot` compares **Freehands SELF** with **Codex 0.178.0** on `openai/gpt-6.3-astra`, reasoning effort `high`. This is a new experiment on the retained tasks, not a rerun of the medium scores or a complete benchmark release. It covers 6 Terminal-Bench, 9 SWE-bench Verified, 7 SWE-Gen Rust, 2 FeatureBench Lite and 2 SlopCodeBench tasks. The extension's `ready: false` refers to the unfilled 30-task quota. Only the 26 `selected` IDs with passing controls are eligible.

Use a dedicated Linux x86-64 Docker host with the local Harbor 0.28.0 Python 3.12 environment (including aiohttp 3.14, python-dotenv and zstandard). Prepare these inputs before running preflight:

- Set `TASKS` to the directory passed to `--tasks`. It contains the ID links (`v0`, `t0`, etc.) pointing at the extracted task directories from [the frozen draw](selection.json). Directory checksums must match both [recorded controls](pilot-extended-controls.json). Preflight does not download datasets, rerun controls or verify Docker image availability.
- Set `CODEX_VENDOR` to the directory passed to `--codex`. It contains `bin/codex`, `bin/codex-code-mode-host` and `codex-path/rg` from `@openai/codex@0.178.0-linux-x64` (`vendor/x86_64-unknown-linux-musl`). All three SHA-256 hashes are checked. The system `codex` is not used.
- For live trials on the default API route, set `OPENAI_API_KEY` in the environment or the checkout's ignored `.env`. The host meter uses the real key; Harbor gets a temporary token. Both containers must be able to reach the host's Docker bridge gateway. Both use the same ephemeral HTTP meter on an isolated host. `exec --allow-private-http --auth api` permits a literal private IPv4 address for this purpose; never send a provider key over plaintext. Keep raw runs outside Git.

### Preflight without model requests

From the repository root, in Bash:

```bash
# Activate your Harbor virtualenv and set TASKS and CODEX_VENDOR to the paths above.
RUNS="${RUNS:-$HOME/benchmark-runs}"
mkdir -p "$RUNS"
pilot=(python -m evals.run_pilot --tasks "${TASKS:?set TASKS}" --codex "${CODEX_VENDOR:?set CODEX_VENDOR}")
INSTALL=$(mktemp -d "$RUNS/install-XXXXXX")
cargo xtask install --no-default-features --root "$INSTALL"
export FREEHANDS_BINARY="$INSTALL/bin/freehands"
python -m unittest evals.test_harbor evals.test_pilot
"${pilot[@]}"  # preflight only; no model requests
```

Select an installed provider with `--tool NAME` (default `ocaml`). `--binary` takes precedence over `FREEHANDS_BINARY`, then the default `cargo xtask install` location. Use a trusted install and keep it unchanged until all trials finish. A standalone CLI is not enough. Preflight verifies that the selected manifest and worker are present and pins both digests alongside the host's. Harbor runs `code_mode check` as the task user before timed execution. The meter checks that Freehands requests advertise the selected function.

### Live API trials

**These commands spend API credits.** Run either a smoke pair or the full comparison. Review the budget first: the meter stops before the next request, not during a request already in progress. For subscription access, use the [host login route](#optional-host-chatgpt-login) instead.

```bash
# Optional paid smoke pair. Do not pool it with the full run.
SMOKE=$(mktemp -d "$RUNS/astra-high-smoke-XXXXXX")
"${pilot[@]}" --only v0 --run "$SMOKE" --budget 5
python evals/export_pilot.py "$SMOKE" > "$SMOKE/results.csv"
```

```bash
# Paid: 52 serial trials, no automatic retries. Choose your own USD threshold.
OUT=$(mktemp -d "$RUNS/astra-high-XXXXXX")
echo "$OUT"
"${pilot[@]}" --run "$OUT" --budget 100 &&
    python evals/export_pilot.py "$OUT" > "$OUT/results.csv"
```

For a three-way comparison, install `freehand-ai==0.1.6` in the Harbor environment and pass `--include-python` to preflight and execution. This adds one trial per task under the **same** spending threshold. Python uses its upstream Harbor runtime and nonstreaming Responses API, with the actual task working directory, a fresh session for each checkpoint, and the same temporary meter credentials. The selection and version are recorded in the run plan. The exporter requires all three results per task and compares Freehands against each control by task ID.

### Accounting and recovery

The budget is an **estimated stop threshold**, not an invoice or a hard spending cap. The meter uses the [pilot rates](native-linux-pilot.md), doubling input rates and using $60/M output above 272k input. All API-key arms have a 32,768-token output ceiling per response, including reasoning. Lower requested limits are preserved. Each new `usage.jsonl` entry records the meter ceiling as `output_cap` and provider-reported `reasoning_tokens` (null if unavailable); earlier runs used 8,192. For incomplete or failed responses with usage, the private ledger also records `incomplete_reason` and, if returned, the last unfinished tool input's character count and final 500 characters. Keep this ledger private; the CSV exporter excludes these diagnostics. Both task order and within-task agent order use seed 42. SlopCodeBench contributes `strict_pass_rate`, the others `reward`.

For reasoning diagnostics, the private ledger records `requested_reasoning_context` (null if omitted), the effective `reasoning_context` reported by the provider, and `previous_response_id_used` (boolean, not the ID). `input_transformations_count` counts all reported transformations. `reasoning_removals` counts only removed reasoning items by reason, grouping unknown reasons under `other`. No raw transformations or reasoning content are logged. Missing reports are `null`, not evidence of zero removals; `{}` means a transformation list was supplied but contained no reported reasoning removals. A successful continuation or cache hit alone does not prove reasoning was rendered.

To resume **between** trials, reuse the same `--run` path, selection and binary. Start a fresh run for the in-container CLI; old host-worker runs are not resumable with this adapter. Completed jobs are validated against the ledger and skipped. A partial job, exception, `unresolved` marker or token mismatch stops the run. Inspect the job log and preserve the raw records; do not delete the marker or count an interrupted trial as a model failure. The CSV exporter requires all requested pairs. The summary on stderr gives sums, not percentages; divide each arm's score sum by its task count.

### Optional host ChatGPT login

For **text-only Freehands SELF and pinned Codex** trials, use a trusted checkout and the host's existing `freehands login` (default home or `FREEHANDS_HOME`). Use only where permitted by your plan. This consumes quota shared with interactive sessions. From the same shell as the pilot example:

```bash
cargo build --locked --no-default-features --example pilot_plan --target-dir target
helper="$PWD/target/$(rustc --print host-tuple)/debug/examples/pilot_plan"
"${pilot[@]}" --chatgpt-helper "$helper" --only v0  # offline preflight
```

**Live pair (uses subscription quota):** This checks model availability and runs both configurations through the host helper.

```bash
OUT=$(mktemp -d "$RUNS/plan-XXXXXX")
"${pilot[@]}" --chatgpt-helper "$helper" --only v0 --run "$OUT" --budget 5
```

The meter starts the helper **on the host** for a fixed-origin WebSocket. Only the Rust helper reads or refreshes the login. Do not mount it or the login directory into task containers. Both agents still receive temporary meter tokens. This route requires `store: false` and allows continuation only from the last response on the same socket. It rejects HTTP, remote file references and hosted tools. There is no API-key fallback; `--include-python` requires the regular API route. The helper hash and route are pinned on resume.

Codex 0.178's empty `generate: false` warmup is acknowledged locally, without forwarding its synthetic ID or charging a turn. Only a redundant `configuration_update` matching the required high reasoning effort is removed. Keep comparisons on the same auth route. The plan does **not** support the API output cap. The budget, ledger and exported costs are **API-equivalent estimates**, not billed charges or remaining quota. If `cache_write_reported` is false, uncached input is priced as ordinary input.

For both WebSocket routes, `usage.jsonl` records seconds for request preparation including lock wait (`dispatch_s`), first upstream event (`first_s`, not first token), last event (`total_s`), longest gap including the first wait (`gap_s`), event count (`events`) and finish time (`ended`, Unix seconds). These include transport time, not just model execution.

## Check the installed code modes

Use the same headless install (`FREEHANDS_BINARY`), Linux host, pinned Codex, tasks and Harbor venv as above. Task images need compatible Linux libraries, Bash and coreutils, not desktop libraries or a separate OCaml installation.

```bash
# No model calls: exercise persistence, stack, pop and timeout/reset on a local image.
FREEHANDS_TEST_IMAGE=ubuntu:24.04 python -m unittest evals.test_notebook
# Check tool attribution and SELF edits against a scripted local Responses server.
# Real Harbor task, no grader or API key.
for tool in bash ocaml javascript starlark; do
    python -m evals.check_self_edit --tool "$tool" "$TASKS/t7" || break
done
```

For a different mode, add `--tool NAME` to the preflight command. Pass the same option to the live command if you decide to run it.

Use `--override-cpus 8` to give both agents eight CPUs per task instead of the task defaults. The run manifest records this override and rejects changes on resume.

Freehands uses connection-local SELF deltas by default. Add `--no-self-continuation` to the pilot command for a full-history comparison. Use a fresh run directory. The plan records this setting; check `incremental`, `request_bytes` and `ttft_s` on `api_response` events to verify actual reuse and latency.

With OCaml, each Freehands checkpoint starts a fresh notebook. The normal Freehands [notebook startup](../docs/ocaml.md#startup-environment) discovers tool paths as the task user. Harbor does not activate any Python environment or choose an interpreter. Cells still run directly, without shell wrappers. Live cells run in order and share state within that checkpoint. Consecutive `inspect` calls can overlap in disposable interpreters. Harbor collects the CLI's session logs under `agent/rust/sessions/`. `self` denotes the memory mode, **not** Bash. Previous published timings used the old adapter; keep new results separate.

## Reproduce the measured deltas offline

The [high-effort CSV](native-linux-high.csv) contains 26 matched pairs from the original GPT-6.3-Astra run (Rust SELF at `4100c3e`, Codex 0.178.0, Harbor 0.28.0). No diagnostic reruns are substituted. The worker predates the Astra request changes and built-in 6.3 price feedback. The separate meter captured costs, but Rust reported `cost unknown` to the agent. A current run is a new experiment.

```bash
python3 evals/pilot_deltas.py --tasks
python3 evals/pilot_deltas.py evals/native-linux-pilot.csv  # separate medium run
```

Negative means less than Codex: `100 * (SELF / Codex - 1)`. The main row compares totals; the equal-suite row compares averages of within-suite means. `time_s` is Harbor agent execution summed over checkpoints, not end-to-end job time or normalized paper timing. `meter_usd` uses the run's estimates. `paper_usd` reprices the same tokens at [Appendix C](https://arxiv.org/pdf/2612.02442#page=19) short rates of $10/$1/$12.50/$50 per million ordinary/read/write/output tokens. Both native runs stayed below 272k input per request. Writes are part of noncached input; the legacy `flat_usd` field charges them at $10, not $12.50. Reasoning is already included in output. Intervals resample matched task pairs 4,000 times (seed 42); they do not capture run-to-run variance.

These are different tasks, models and harness versions from the paper. Only six tasks are from the Terminal-Bench family. Table 4 pins Codex 0.156.1 and GPT-6-astra for Terminal-Bench 4 (63 tasks, five rounds). Appendix H reports both calibrated times and a separate simultaneous rerun; our trials were serial. Do not infer an implementation regression or a replication of the paper from the ratio alone.

## How the pilot tasks were selected

[Legacy findings](native-linux-legacy.md) and [CSV](native-linux-legacy.csv) cover 54 scheduled legacy trials. Do not pool those trials with the new pilot.

[The frozen draw](selection.json) records seed 42, the ordered candidate pools and 12-task quotas. [Control results](pilot-controls.json) contain sanitized reference and no-op measurements; `f1` and `f3` had nonzero exits while applying the reference patch despite receiving reward 1, so `f4` was promoted. No model scores were used to make replacements. The [30-task extension plan](extension.json) preserves the draw and requires the same checks. Run `python evals/check_pilot.py /path/to/pilot/jobs` with Python 3.12 and optionally `--extended`. The check uses sibling `tasks/` manifests for multistep checkpoint counts. Pending and failed controls are not eligible. These are infrastructure checks, not scores for either model harness.

The recorded medium-effort pilot compared Freehands SELF with Codex 0.178.0 using GPT-6.3-Astra. The first Codex calibration attempt on v0 had a missing code-mode host, so it is an installation failure, not evidence of model performance. Preserve the cost and report any diagnostic rerun separately. The recorded paid pilot used a private local request meter and an 8,192 token per-response ceiling, not the unmetered legacy runner. Do not run `run_eval.sh` to reproduce the pilot.

[Final native pilot results](native-linux-pilot.md) · [Sanitized paired CSV](native-linux-pilot.csv)

## Legacy nine-task comparison

This section covers the earlier Terminal-Bench Sample 2.0 comparison, not the native pilot.

### Regenerate tables offline

`results.json` contains per-task measurements, not prompts, commands, credentials or conversations. Generate the [tables](tables.md) from that file with Python 3.11 or later:

```sh
python3 evals/summarize.py
```

The report counts setup and runtime exceptions as failures. It excludes them from resource means instead of treating missing tokens as free calls. A verifier that failed to install `uv` is a separate issue: Harbor recorded a zero, and the agent still spent time and tokens. The sensitivity table drops those tasks from all arms. Paired deltas compare tasks with measurements in both arms, regardless of pass/fail. The paired bootstrap uses 4,000 resamples of tasks and seed 42. The normalizer uses $10/M uncached input, $1/M cached input and $50/M output, not the CLI pricing table or an invoice.

### Repeat the Freehands trials (paid, requires Docker)

Use a dedicated Linux host with Docker, Rust, Harbor 0.28.0 and the same local `terminal-bench-sample@2.0` files. Activate the environment containing Harbor. Set `DATASET` to the dataset directory. The script runs `harbor` from PATH unless you set `HARBOR` to its executable. Set `RUNS` to the directory containing the baseline runs. For this legacy script, supply your own Responses proxy via `OPENAI_BASE_URL` and `FREEHANDS_METER_TOKEN` (a scoped proxy credential, **not** your provider key). The script uses a temporary headless `cargo xtask install` and defaults to Bash for the legacy comparison. Override with `FREEHANDS_TOOL`. The [26-task runner](#run-the-26-native-pairs-at-high-effort) has its own meter. Do not mount the repo or `.env` inside the task environment.

```sh
# Offline adapter tests with the installed Harbor library
python -m unittest evals.test_harbor

# Two Rust arms x nine tasks. Use a new output path each time.
OUT="$RUNS/freehands-9"
bash evals/run_eval.sh "$OUT"

# Historical baseline layout: {smoke3,rest7}/{assistant1-self,assistant1-api,codex}/<job>/<trial>/result.json
python3 evals/summarize.py --extract "$OUT" --reference "$RUNS" > "$RUNS/freehands-results.json"
```

Review the output before replacing `evals/results.json`. Extraction refuses missing or duplicate trials. The official dataset is not vendored. This experiment only uses the nine tasks explicitly listed in `run_eval.sh`. The Python and Codex numbers are from prior trials, not re-executions. Reruns of this checkout include the WebSocket idle-rotation fix.

### Disconnect-only diagnostic (optional, also paid)

The recorded primary worker predates the 60-second idle socket rotation. The diagnostic used a separate build and output directory. With the original raw runs present, supply their path as the second argument to select only the mode/task pairs whose worker log contains `Error: WebSocket closed`:

```sh
PREVIOUS="$RUNS/freehands-9"
RECHECK="$RUNS/freehands-recheck"
CARGO_TARGET_DIR="$RUNS/diagnostic-build" bash evals/run_eval.sh "$RECHECK" "$PREVIOUS"
python3 evals/summarize.py --diagnostic "$RECHECK"
```

Each diagnostic trial starts a new session. It does not replay the interrupted transcript or guarantee that the model chooses the same tools. Do not substitute diagnostic scores into the primary report.

## Five-benchmark release audit (2026-12-16)

The nine-task comparison is **not** a replication of [Freehand, Appendix C, Table 4](https://arxiv.org/pdf/2612.02442#page=20). The nine legacy task IDs have no overlap with the current Terminal-Bench manifest. Do not pool their scores.

Run `python evals/check_releases.py` (Python 3.12, Harbor 0.28.0 and httpx). This makes public metadata and source requests only. [Pins](releases.json) are immutable; the Harbor checks also fail on `latest` drift. Non-Harbor checks validate the recorded revisions, not future releases. Review upstream releases before updating pins.

| Upstream | Public release checked | Paper | Scope of check |
|---|---|---:|---|
| [Terminal-Bench](https://github.com/harbor-framework/terminal-bench/releases/tag/v4.1.0) | [Hub revision 6](https://hub.harborframework.com/datasets/terminal-bench/terminal-bench/latest) (4.1.1), 66 tasks | 63 | All 63 [CPU-only](https://hub.harborframework.com/datasets/terminal-bench/terminal-bench-cpu-only/latest) task revisions are in the full release. Paper IDs not confirmed. |
| [Terminal-Bench Science](https://github.com/harbor-framework/terminal-bench-science/releases/tag/v0.1.0) | v0.1.0, Hub revision 10, 70 tasks | 70 | Resolvable Harbor manifest; no task execution. |
| [Agents' Last Exam](https://github.com/rdi-berkeley/agents-last-exam/blob/main/docs/releases/v1.1.md) | v1.1, 122 active | 105 | Five list checksums; 119 CPU + 3 GPU, 78 Docker-supported. No paper subset inferred. |
| [OSWorld](https://github.com/xlang-ai/OSWorld-V2/tree/osworld-v2.1) | 2.1, 108 tasks | 108 | Hash manifest, filenames and both Hugging Face revisions match. Task and asset access is gated; local bytes and guest VM not verified. |
| [AutomationBench](https://github.com/zapier/AutomationBench/releases/tag/1.5.0.1) | 1.5.0.1, 30 public tasks | 600 | Git blobs and task factory counts in six domains. The public set was replaced, not just patched. |

This is a release inventory, **not** a runtime readiness check. Before paying for trials, review task eligibility, provision isolated environments and required assets, and test eligible verifiers with known-good and negative controls. Keep infrastructure errors separate from model failures. A paper reproduction needs original manifests, model/effort, harness pins and scoring; matching counts alone do not establish equivalence.

### Local no-model preflight (2026-12-16)

`python evals/check_releases.py --configs` checked all 136 distinct Harbor registry digests and parsed their configs with Harbor 0.28.0. This does not verify the contents of all image layers. The following are separate local runs, not model scores:

| Suite | Local evidence | Remaining limit |
|---|---|---|
| Terminal-Bench | One screened Docker task: oracle 1, no-op 0, no trial exceptions | 1 of 66 exercised, not a suite-wide verifier pass |
| Terminal-Bench Science | One screened Docker task: oracle 1, no-op 0, no trial exceptions | 1 of 70 exercised |
| ALE | Host preflight passed for 62 selected entry points, 29 locked dependencies; published Docker digest matched. 42/43 upstream host, data and judge-preflight tests passed. Adding the missing `formulas` import probe in a separate copy gave 43/43. | Reference download returned HTTP 401. No live judge or VM. NVIDIA driver/library mismatch on this host. |
| OSWorld | 12 release and evaluator error tests passed. KVM API 12 accessible. | Both pinned Hugging Face datasets returned HTTP 401 `GatedRepo`; no guest tasks graded. |
| AutomationBench | 2,104 upstream tests passed. All 30 seeded worlds scored zero on partial and full credit before any actions. | No successful workflow replay for each individual task. |

Request access through the official [ALE reference](https://huggingface.co/datasets/agents-last-exam/agents-last-exam-reference), [OSWorld tasks](https://huggingface.co/datasets/xlangai/osworld_v2_tasks) and [OSWorld assets](https://huggingface.co/datasets/xlangai/osworld_v2_assets_gated) pages. Keep access tokens and data outside the repository. No dataset, grader or score from the legacy run was modified.
