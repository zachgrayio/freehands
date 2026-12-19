# Harbor comparison

**Native Linux pilots:** [24 OCaml pairs](#ocaml-pilot-results) · [26 Bash pairs](native-linux-pilot.md) · [Reproduce the context audit offline](compaction-repro.md) · [Legacy comparison](native-linux-legacy.md)

`examples/harbor.rs` runs the Rust agent on the host. `harbor_agent.py` is the Python API adapter for Harbor 0.28.0, not an alternative implementation of the agent. Model commands only run via `environment.exec` in the task container. Harbor defaults to Bash for historical comparisons. See [OCaml mode](#benchmark-the-embedded-ocaml-notebook) to select the notebook explicitly. For local memory, the bridge copies the transcript into the container and checks the hash after each command. The Rust worker keeps logs on the host. Do not publish raw session or trial directories. The worker defaults to 1,000 model steps per task. Pass a positive integer as the Harbor agent argument `max_turns` to change this limit.

To compare serial and parallel reads, set `FREEHANDS_PARALLEL_READS=1` (default) or `FREEHANDS_PARALLEL_READS=4` before starting Harbor. The agent argument `max_parallel_reads` overrides the environment. Both runs use the same Bash schema and prompt.

## Review the recorded run (offline)

`results.json` contains per-task measurements, not prompts, commands, credentials or conversations. Generate the [tables](tables.md) from that file with Python 3.11 or later:

```sh
python3 evals/summarize.py
```

The report counts setup and runtime exceptions as failures. It excludes them from resource means instead of treating missing tokens as free calls. A verifier that failed to install `uv` is a separate issue: Harbor recorded a zero, and the agent still spent time and tokens. The sensitivity table drops those tasks from all arms. Paired deltas compare tasks with measurements in both arms, regardless of pass/fail. The paired bootstrap uses 4,000 resamples of tasks and seed 42. The normalizer uses $10/M uncached input, $1/M cached input and $50/M output, not the CLI pricing table or an invoice.

## Repeat the Rust trials (paid, requires Docker)

Use a dedicated Linux host with Docker, Rust, Harbor 0.28.0 and the same local `terminal-bench-sample@2.0` files. Activate the environment containing Harbor. Set `HARBOR` to its executable and `DATASET` to the dataset directory. Set `RUNS` to the directory containing the baseline runs. Put `OPENAI_API_KEY` in the checkout's ignored `.env` file. This worker only supports API key auth. Do not mount the repo or `.env` inside the task environment.

```sh
# Offline bridge tests with the installed Harbor library
python -m unittest evals.test_harbor

# Two Rust arms x nine tasks. Use a new output path each time.
OUT="$RUNS/freehands-9"
bash evals/run_eval.sh "$OUT"

# Historical baseline layout: {smoke3,rest7}/{assistant1-self,assistant1-api,codex}/<job>/<trial>/result.json
python3 evals/summarize.py --extract "$OUT" --reference "$RUNS" > "$RUNS/freehands-results.json"
```

Review the output before replacing `evals/results.json`. Extraction refuses missing or duplicate trials. The official dataset is not vendored. This experiment only uses the nine tasks explicitly listed in `run_eval.sh`. The Python and Codex numbers are from prior trials, not re-executions. Reruns of this checkout include the WebSocket idle-rotation fix described in [the results](../EVAL_RESULTS.md).

## Disconnect-only diagnostic (optional, also paid)

The recorded primary worker predates the 60-second idle socket rotation. The diagnostic used a separate build and output directory. With the original raw runs present, supply their path as the second argument to select only the mode/task pairs whose worker log contains `Error: WebSocket closed`:

```sh
PREVIOUS="$RUNS/freehands-9"
RECHECK="$RUNS/freehands-recheck"
CARGO_TARGET_DIR="$RUNS/diagnostic-build" bash evals/run_eval.sh "$RECHECK" "$PREVIOUS"
python3 evals/summarize.py --diagnostic "$RECHECK"
```

Each diagnostic trial starts a new session. It does not replay the interrupted transcript or guarantee that the model chooses the same tools. Do not substitute diagnostic scores into the primary report.

## Five-benchmark release audit (2026-12-16)

The comparison above is **not** a replication of [Freehand, Appendix C, Table 4](https://arxiv.org/pdf/2612.02442#page=20). The nine legacy task IDs have no overlap with the current Terminal-Bench manifest. Do not pool their scores.

Run `~/.venvs/harbor/bin/python evals/check_releases.py` (Python 3.12, Harbor 0.28.0 and httpx). This makes public metadata and source requests only. [Pins](releases.json) are immutable; the Harbor checks also fail on `latest` drift. Non-Harbor checks validate the recorded revisions, not future releases. Review upstream releases before updating pins.

| Upstream | Public release checked | Paper | Scope of check |
|---|---|---:|---|
| [Terminal-Bench](https://github.com/harbor-framework/terminal-bench/releases/tag/v4.1.0) | [Hub revision 6](https://hub.harborframework.com/datasets/terminal-bench/terminal-bench/latest) (4.1.1), 66 tasks | 63 | All 63 [CPU-only](https://hub.harborframework.com/datasets/terminal-bench/terminal-bench-cpu-only/latest) task revisions are in the full release. Paper IDs not confirmed. |
| [Terminal-Bench Science](https://github.com/harbor-framework/terminal-bench-science/releases/tag/v0.1.0) | v0.1.0, Hub revision 10, 70 tasks | 70 | Resolvable Harbor manifest; no task execution. |
| [Agents' Last Exam](https://github.com/rdi-berkeley/agents-last-exam/blob/main/docs/releases/v1.1.md) | v1.1, 122 active | 105 | Five list checksums; 119 CPU + 3 GPU, 78 Docker-supported. No paper subset inferred. |
| [OSWorld](https://github.com/xlang-ai/OSWorld-V2/tree/osworld-v2.1) | 2.1, 108 tasks | 108 | Hash manifest, filenames and both Hugging Face revisions match. Task and asset access is gated; local bytes and guest VM not verified. |
| [AutomationBench](https://github.com/zapier/AutomationBench/releases/tag/1.5.0.1) | 1.5.0.1, 30 public tasks | 600 | Git blobs and task factory counts in six domains. The public set was replaced, not just patched. |

This is a release inventory, **not** a runtime readiness check. Before paying for trials, review task eligibility, provision isolated environments and required assets, and test eligible verifiers with known-good and negative controls. Keep infrastructure errors separate from model failures. A paper reproduction needs original manifests, model/effort, harness pins and scoring; matching counts alone do not establish equivalence.

### Local no-model preflight (2026-12-16)

`~/.venvs/harbor/bin/python evals/check_releases.py --configs` checked all 136 distinct Harbor registry digests and parsed their configs with Harbor 0.28.0. This does not verify the contents of all image layers. The following are separate local runs, not model scores:

| Suite | Local evidence | Remaining limit |
|---|---|---|
| Terminal-Bench | One screened Docker task: oracle 1, no-op 0, no trial exceptions | 1 of 66 exercised, not a suite-wide verifier pass |
| Terminal-Bench Science | One screened Docker task: oracle 1, no-op 0, no trial exceptions | 1 of 70 exercised |
| ALE | Host preflight passed for 62 selected entry points, 29 locked dependencies; published Docker digest matched. 42/43 upstream host, data and judge-preflight tests passed. Adding the missing `formulas` import probe in a separate copy gave 43/43. | Reference download returned HTTP 401. No live judge or VM. NVIDIA driver/library mismatch on this host. |
| OSWorld | 12 release and evaluator error tests passed. KVM API 12 accessible. | Both pinned Hugging Face datasets returned HTTP 401 `GatedRepo`; no guest tasks graded. |
| AutomationBench | 2,104 upstream tests passed. All 30 seeded worlds scored zero on partial and full credit before any actions. | No successful workflow replay for each individual task. |

Request access through the official [ALE reference](https://huggingface.co/datasets/agents-last-exam/agents-last-exam-reference), [OSWorld tasks](https://huggingface.co/datasets/xlangai/osworld_v2_tasks) and [OSWorld assets](https://huggingface.co/datasets/xlangai/osworld_v2_assets_gated) pages. Keep access tokens and data outside the repository. No dataset, grader or score from the legacy run was modified.

## Native pilot and legacy data

[Legacy findings](native-linux-legacy.md) and [CSV](native-linux-legacy.csv) cover 54 scheduled legacy trials. Do not pool those trials with the new pilot.

[The frozen draw](selection.json) records seed 42, the ordered candidate pools and 12-task quotas. [Control results](pilot-controls.json) contain sanitized reference and no-op measurements; `f1` and `f3` had nonzero exits while applying the reference patch despite receiving reward 1, so `f4` was promoted. No model scores were used to make replacements. The [30-task extension plan](extension.json) preserves the draw and requires the same checks. Run `python evals/check_pilot.py /path/to/pilot-onPH/jobs` with Python 3.12 and optionally `--extended`. The check uses sibling `tasks/` manifests for multistep checkpoint counts. Pending and failed controls are not eligible. These are infrastructure checks, not scores for either model harness.

The native pilot runs only Rust self and Codex 0.178.0, GPT-6.3-astra medium. The first Codex calibration attempt on v0 had a missing code-mode host, so it is an installation failure, not evidence of model performance. Preserve the cost and report any diagnostic rerun separately. The recorded paid pilot used a private local request meter and an 8,192 token per-response ceiling, not the unmetered legacy runner. Do not run `run_eval.sh` to reproduce the pilot.

[Final native pilot results](native-linux-pilot.md) · [Sanitized paired CSV](native-linux-pilot.csv)

## Run the 26 native pairs at high effort

`python -m evals.run_pilot` compares **Freehand Rust self** with **Codex 0.178.0** on `openai/gpt-6.3-astra`, reasoning effort `high`. This is a new experiment on the retained tasks, not a rerun of the medium scores or a complete benchmark release. It covers 6 Terminal-Bench, 9 SWE-bench Verified, 7 SWE-Gen Rust, 2 FeatureBench Lite and 2 SlopCodeBench tasks. The extension's `ready: false` refers to the unfilled 30-task quota. Only the 26 `selected` IDs with passing controls are eligible.

Use a dedicated Linux x86-64 Docker host with the local Harbor 0.28.0 Python 3.12 environment (including aiohttp 3.14, python-dotenv and zstandard). The example uses the original local cache, **not** the historical worker or scores:

- `--tasks` contains the ID links (`v0`, `t0`, etc.) pointing at the extracted task directories from [the frozen draw](selection.json). Directory checksums must match both [recorded controls](pilot-extended-controls.json). Preflight does not download datasets, rerun controls or verify Docker image availability.
- `--codex` contains `bin/codex`, `bin/codex-code-mode-host` and `codex-path/rg` from `@openai/codex@0.178.0-linux-x64` (`vendor/x86_64-unknown-linux-musl`). All three SHA-256 hashes are checked. The system `codex` is not used.
- Set `OPENAI_API_KEY` in the environment or the checkout's ignored `.env`. The host meter uses the real key; Harbor gets a temporary token. Codex containers must be able to reach the host's Docker bridge gateway. Keep raw runs outside Git.

From the repository root, in Bash:

```bash
# Activate your Harbor virtualenv and set TASKS and CODEX_VENDOR to the paths above.
RUNS="${RUNS:-$HOME/benchmark-runs}"
mkdir -p "$RUNS"
pilot=(python -m evals.run_pilot --tasks "${TASKS:?set TASKS}" --codex "${CODEX_VENDOR:?set CODEX_VENDOR}")
cargo build --locked --example harbor --target-dir target
python -m unittest evals.test_harbor evals.test_pilot
"${pilot[@]}"  # preflight only; no model requests

# Optional paid smoke pair. Do not pool it with the full run.
SMOKE=$(mktemp -d "$RUNS/astra-high-smoke-XXXXXX")
"${pilot[@]}" --only v0 --run "$SMOKE" --budget 5
python evals/export_pilot.py "$SMOKE" > "$SMOKE/results.csv"

# Paid: 52 serial trials, no automatic retries. Choose your own USD threshold.
OUT=$(mktemp -d "$RUNS/astra-high-XXXXXX")
echo "$OUT"
"${pilot[@]}" --run "$OUT" --budget 100 &&
    python evals/export_pilot.py "$OUT" > "$OUT/results.csv"
```

The budget is an **estimated stop threshold**, not an invoice or a hard spending cap. The meter checks before each request, so the last call can exceed it. It uses the [pilot rates](native-linux-pilot.md), doubling input rates and using $60/M output above 272k input. Both arms now have a 32,768-token output ceiling per response, including reasoning. Lower requested limits are preserved. Each new `usage.jsonl` entry records the meter ceiling as `output_cap`; earlier runs used 8,192. Both task order and within-pair order use seed 42. SlopCodeBench contributes `strict_pass_rate`, the others `reward`.

To resume **between** trials, reuse the same `--run` path, selection and worker. Completed jobs are validated against the ledger and skipped. A partial job, exception, `unresolved` marker or token mismatch stops the run. Inspect the job log and preserve the raw records; do not delete the marker or count an interrupted trial as a model failure. The CSV exporter requires all requested pairs. The summary on stderr gives sums, not percentages; divide each arm's score sum by its task count.

## Benchmark the embedded OCaml notebook

Use the same Linux host, pinned Codex, tasks and Harbor venv as above. Build all three targets together. Keep Cargo's layout: `examples/harbor` runs on the host; the adapter uploads `freehands` and `examples/harbor_notebook` to the task. The latter runs the standard `Local` runner as the task user. It launches the notebook **embedded in `freehands`**, not a separate OCaml installation. The task image needs compatible Linux libraries, Bash, coreutils and an executable `/tmp`.

```bash
cargo build --locked --release --target-dir target --bin freehands --example harbor --example harbor_notebook
export FREEHANDS_WORKER="$PWD/target/release/examples/harbor"
# No provider calls: exercise persistence, stack, pop and timeout/reset on a local image.
FREEHANDS_TEST_IMAGE=ubuntu:24.04 python -m unittest evals.test_notebook
# Scripted local Responses server, real Harbor task, no grader or API key.
python evals/check_self_edit.py --tool ocaml "$TASKS/t7"

pilot=(python -m evals.run_pilot --tool ocaml --worker "$FREEHANDS_WORKER" \
       --tasks "${TASKS:?set TASKS}" --codex "${CODEX_VENDOR:?set CODEX_VENDOR}")
"${pilot[@]}"  # preflight only

# Paid: same 26 pairs and estimated stop threshold as above. Use a new run directory.
OUT=$(mktemp -d "$RUNS/ocaml-high-XXXXXX")
"${pilot[@]}" --run "$OUT" --budget 100 &&
    python evals/export_pilot.py "$OUT" > "$OUT/results.csv"
```

Freehands uses connection-local SELF deltas by default. Add `--no-self-continuation` to the pilot command for a full-history comparison. Use a fresh run directory. The plan records this setting; check `incremental`, `request_bytes` and `ttft_s` on `api_response` events to verify actual reuse and latency.

Each Freehands checkpoint starts a fresh notebook. Cells run serially and share state within that checkpoint. The host sees a bounded preview; full cell output stays in the task. Transcript edits still round-trip in SELF mode. Notebook installation and shutdown are included in agent execution time. The plan pins the tool and all three binary hashes. The exporter checks checkpoint metadata and adds a `tool` column for notebook runs. `self` denotes the memory mode, **not** Bash. The Codex arm is unchanged.

## OCaml pilot results

[Per-task CSV](native-linux-ocaml-high.csv) · [Comparison table](../README.md#benchmarks)

This single-agent run used Freehands SELF at `e29fabb` with the embedded OCaml notebook, Codex CLI 0.178.0 and Harbor 0.28.0 on Linux. Both agents used GPT-6.3-Astra at high reasoning effort. The Freehands build sent full history, before incremental SELF requests became the default. This run is separate from the earlier 26-pair Bash comparison.

| Suite | Matched tasks | Freehands score | Codex score | Freehands cost | Codex cost |
|---|---:|---:|---:|---:|---:|
| Terminal-Bench | 5 | 4/5 | 3/5 | $13.82 | $13.20 |
| SWE-bench Verified | 8 | 7/8 | 7/8 | $1.98 | $3.19 |
| SWE-Gen Rust | 7 | 3/7 | 3/7 | $8.68 | $11.93 |
| FeatureBench Lite | 2 | 1/2 | 1/2 | $4.08 | $4.40 |
| SlopCodeBench | 2 | 71.37% | 71.37% | $10.62 | $12.78 |
| **All tasks** | **24** | **68.45%** | **64.28%** | **$39.19** | **$45.50** |

The table and CSV retain the original verifier scores. Each task contributes one score: `strict_pass_rate` for SlopCodeBench and binary `reward` otherwise. The overall score is the mean across tasks, not across suites. Costs use the [pilot meter](pilot_meter.py) and include only the 48 retained trials. Differences use unrounded totals. Time is summed agent execution across checkpoints, not end-to-end job time.

- **Score differences:** Freehands passed Xarray #6938 and VBA UserForm Port where Codex did not. On Django #14493, the Freehands verifier failed to fetch a requirements file after the tests ran. An offline replay of the saved test logs produced identical successful reports for both agents (1 previously failing test and 36 regression tests). Changing only Freehands `v3` from 0 to 1 gives **72.61% vs. 64.28%**. No model was rerun for this correction.
- **Exclusions:** Of the [26 selected tasks](pilot-extended-controls.json), Django #12143 (`v5`) was blocked by the provider and WDM Design (`t5`) failed at notebook startup. Both tasks were excluded for both agents, not scored as failures.
- **Output limit:** Both Reqwest #547 trials and Codex's Xarray trial used an 8,192-token per-response ceiling. Freehands hit that limit on Xarray. Its interrupted attempt was excluded and retried after raising the ceiling to 32,768 for the rest of the run. The Xarray comparison therefore used different ceilings.

Recompute paired resource differences offline with `python3 evals/pilot_deltas.py evals/native-linux-ocaml-high.csv --tasks`.

## Reproduce the measured deltas offline

The [high-effort CSV](native-linux-high.csv) contains 26 matched pairs from the original GPT-6.3-Astra run (Rust SELF at `4100c3e`, Codex 0.178.0, Harbor 0.28.0). No diagnostic reruns are substituted. The worker predates the Astra request changes and built-in 6.3 price feedback. The separate meter captured costs, but Rust reported `cost unknown` to the agent. A current run is a new experiment.

```bash
python3 evals/pilot_deltas.py --tasks
python3 evals/pilot_deltas.py evals/native-linux-pilot.csv  # separate medium run
```

Negative means less than Codex: `100 * (SELF / Codex - 1)`. The main row compares totals; the equal-suite row compares averages of within-suite means. `time_s` is Harbor agent execution summed over checkpoints, not end-to-end job time or normalized paper timing. `meter_usd` uses the run's estimates. `paper_usd` reprices the same tokens at [Appendix C](https://arxiv.org/pdf/2612.02442#page=19) short rates of $10/$1/$12.50/$50 per million ordinary/read/write/output tokens. Both native runs stayed below 272k input per request. Writes are part of noncached input; the legacy `flat_usd` field charges them at $10, not $12.50. Reasoning is already included in output. Intervals resample matched task pairs 4,000 times (seed 42); they do not capture run-to-run variance.

These are different tasks, models and harness versions from the paper. Only six tasks are from the Terminal-Bench family. Table 4 pins Codex 0.156.1 and GPT-6-astra for Terminal-Bench 4 (63 tasks, five rounds). Appendix H reports both calibrated times and a separate simultaneous rerun; our trials were serial. Do not infer an implementation regression or a replication of the paper from the ratio alone.
