# Evaluations

| Comparison | Protocol and results | Trial data |
|---|---|---|
| SQL and Auto vs Python Freehand and Codex | [DABstep](../docs/benchmarks.md#dabstep) | [36 trials](results/dabstep.csv) |
| Single-agent code modes vs Codex | [Harbor](../docs/benchmarks.md#single-agent-tasks) | [112 trials](results/harbor-code-modes.csv) |
| Shared-checkout code modes vs Codex | [PeerBench](../docs/benchmarks.md#peerbench) | [21 groups](results/peerbench-code-modes.csv) |
| Peering on vs off | [CooperBench pairs](../docs/peering.md#benchmark-details) | [30 groups](results/peering.csv) |

For SQL data analysis, use [DABstep](#dabstep-with-sql). For concurrent tasks, use the [PeerBench guide](peerbench/README.md). The [16-task matrix](#published-harbor-matrix) and the [26-task paired runner](#harbor-preflight) use different task selections.

## Setup

Run from the repository root in Bash on a dedicated Linux x86-64 Docker host. Use Python 3.12 in a virtual environment. The default checks need no API access.

```bash
python -m pip install 'harbor==0.28.0' 'aiohttp==3.14.*' python-dotenv zstandard
python -m unittest discover -s evals/tests

RUNS="${RUNS:-$HOME/benchmark-runs}"
mkdir -p "$RUNS"
bazel build -c opt //evals
```

Both suites default to the optimized Bazel bundle: a headless host, six workers and Clang's builtin headers and notices. Keep `clang_resources/licenses` with the worker. C++ also needs standard C++ development headers in the task image (for example, `g++` on Ubuntu). The first build compiles LLVM. The host-only login helper is never copied to a task.

Use `--binary PATH` or `FREEHANDS_BINARY` to override the host. Keep the workers and manifests beside it. A standard install without `cpp.toml` runs the original four modes. An explicit `--tool cpp` never falls back to another mode.

For [auto mode](../docs/collaborative-notebooks.md#auto-mode), add `--tool auto` to the Harbor matrix, DABstep runner or PeerBench matrix below. This is one Freehands arm with all six providers, not six trials. The harness checks every worker (including C++) and rejects requests missing any provider. Published matrix defaults are unchanged.

Each auto response in `usage.jsonl` includes ordered `routes` (provider and action only). These are model requests, not proof of execution. Count `help` separately and compare adjacent non-help providers within each agent's task to measure switches. Harbor's session `events.jsonl` records completed cells with provider, action, exit code and duration.

Set `CODEX_VENDOR` to `vendor/x86_64-unknown-linux-musl` from `@openai/codex@0.178.0-linux-x64`. Both suites [verify](distribution.py) the CLI, code-mode host and `rg` against pinned hashes when running a comparison with Codex.

## DABstep with SQL

[Adyen's DABstep](https://huggingface.co/datasets/adyen/DABstep) asks questions about payment data. This runs Freehands with the [DuckDB notebook](../code_modes/sql/README.md) on Harbor's [pinned default split](harbor/dabstep.py): 72 easy and 378 hard tasks. Harbor grades `/app/answer.txt` with its original verifier. By default only Freehands runs. Add `--codex "$CODEX_VENDOR"` for Codex, `--include-python` for [Python Freehand](#python-freehand-control), or both. All agents get identical data checks and share the budget.

```bash
SQL=$(mktemp -d "$RUNS/sql-XXXXXX")
dab=(python -m evals.harbor.runner --dabstep --tasks "$SQL/tasks")
"${dab[@]}" --fetch             # download and validate all 450 tasks, no inference
"${dab[@]}" --only 1 178        # preflight one easy and one hard task
```

The first Docker build needs internet access. The adapter checks all seven input files before inference. For a **paid** smoke run, set `OPENAI_API_KEY` or add `--chatgpt-helper "$helper"` for [host login](#optional-host-chatgpt-login):

```bash
"${dab[@]}" --only 1 178 --run "$SQL/smoke" --budget 5 &&
    python -m evals.harbor.export "$SQL/smoke" > "$SQL/smoke/results.csv"
```

To preflight the [nine published questions](../docs/benchmarks.md#dabstep), install `freehand-ai==0.1.6` and set `CODEX_VENDOR` and the [host login helper](#optional-host-chatgpt-login). Append `--run "$SQL/comparison" --budget USD` with a numeric threshold for a paid run of the 27 SQL, Codex and Python trials. For the nine Auto trials, replace `--codex "$CODEX_VENDOR" --include-python` with `--tool auto` and use a separate run directory.

```bash
"${dab[@]}" --only 8 21 38 178 1472 1513 1702 1819 2528 \
    --codex "$CODEX_VENDOR" --include-python --chatgpt-helper "$helper"
```

`--only` takes original numeric task IDs. Omit it for the full split in a new run directory with a suitable budget. The [budget and resume rules](#live-trials-and-accounting) apply. The exporter reports overall, easy and hard accuracy per agent and writes one row per trial.

## Published Harbor matrix

The [manifest](harbor/matrix.json) pins eight SWE-bench Verified and eight SWE-Gen Rust tasks by content reference and control-validated checksum. The [launcher](harbor/matrix.py) applies the [Rayon verifier correction](../docs/benchmarks.md#grading-notes) on download. Use a new task path outside the checkout. From the setup shell:

```bash
matrix=(python -m evals.harbor.matrix --tasks "$RUNS/swe16" --codex "${CODEX_VENDOR:?}")
"${matrix[@]}" --fetch  # download once and preflight, no inference
"${matrix[@]}"          # recheck existing tasks
```

The published run used [host login](#optional-host-chatgpt-login). After setting `helper` below, run the following **only to spend quota**. Set `BUDGET` to the estimated USD threshold for the whole matrix. For the API route, export `OPENAI_API_KEY` and omit `--chatgpt-helper`.

```bash
"${matrix[@]}" --chatgpt-helper "$helper" --budget "${BUDGET:?}" --run "$RUNS/swe16-live"
```

By default each task runs the installed coding modes (Bash, Starlark, OCaml, JavaScript and C++) and Codex in parallel with four CPUs each. SQL is evaluated separately on DABstep. Run the additional Auto arm in a separate directory with `--tool auto`, or use `--tool auto --only v22` for Auto on Flask. Results go to `results.csv` in the new run directory. A timeout, refusal or audit error is marked `incomplete`, not a grading failure. The launcher finishes that batch and stops. Review the private logs, then select remaining IDs with `--only` in a new directory and adjust the remaining budget. Concurrent requests can overshoot the threshold.

### Python Freehand control

Install `freehand-ai==0.1.6` in the Harbor environment. Add `--include-python` to run all seven configurations with the full bundle, or `--python-only` to run just the upstream Python agent. Python alone needs neither a Freehands install nor Codex. Use the same task directory and [host login helper](#optional-host-chatgpt-login) as above:

```bash
python -m evals.harbor.matrix --tasks "$RUNS/swe16" --python-only --chatgpt-helper "$helper"
```

This checks the setup without inference. Add `--run NEW_DIRECTORY --budget USD` for live trials. With host login, the Python adapter streams responses and uses a session cache key. The host meter relays those local HTTP requests over the same ChatGPT WebSocket transport used by Freehands and Codex. Python still sends its own prompt and history. Without the helper, the adapter uses its upstream nonstreaming API-key configuration.

## Harbor preflight

Set `TASKS` to a directory of ID symlinks (such as `v0`) pointing to extracted Harbor tasks. Match the IDs and revisions in [selection.json](harbor/selection.json) to the `selected` list in [controls.json](harbor/controls.json). Only tasks where the reference passed and the no-op failed are eligible. Preflight checks both recorded checksums, the executables and the Docker bridge. It does not download tasks or pull images.

```bash
pair=(python -m evals.harbor.runner --tasks "${TASKS:?}" --codex "${CODEX_VENDOR:?}")
"${pair[@]}" --only v0  # omit --only to check all 26
```

To audit local control jobs, run `python -m evals.harbor.check_controls /path/to/jobs` with sibling `tasks/` manifests. It emits JSON and exits nonzero if the [quotas](harbor/quotas.json) are not filled. The recorded 26 eligible tasks fall short of the 30-task target.

The [adapter](harbor/agent.py) runs `freehands exec --json` as the task user in SELF mode, with a fresh session per checkpoint. Two optional checks use scripted responses, not a model:

```bash
FREEHANDS_TEST_IMAGE=ubuntu:24.04 python -m unittest evals.tests.test_notebook  # local image
python -m evals.tests.check_self_edit --tool ocaml "$TASKS/t7"  # real task, no grader
```

## Live trials and accounting

**Live trials consume API credits or subscription quota.** Keep raw runs outside Git. Logs can contain prompts, commands, credentials and private model output. Set `OPENAI_API_KEY` on the host or use the [host login](#optional-host-chatgpt-login) below. Only temporary tokens go to containers. Harbor needs access to the host meter over the Docker bridge; use an isolated host.

```bash
# Paid: one pair, GPT-6.3-Astra at high reasoning effort.
OUT=$(mktemp -d "$RUNS/harbor-XXXXXX")
"${pair[@]}" --only v0 --run "$OUT" --budget 5 &&
    python -m evals.harbor.export "$OUT" > "$OUT/results.csv"
```

The 26-task runner runs serially. `--budget` applies to the whole run. Omit `--only` for all tasks and choose a suitable budget. `--override-cpus N` applies to both agents. `--include-python` adds the upstream `freehand-ai==0.1.6` adapter if installed.

Resume between trials with the same command, directory and binaries. A partial job, unresolved usage or token mismatch stops the run. Inspect the logs rather than deleting markers or counting an interruption as a grading failure. The exporter requires complete pairs and writes summaries to stderr.

The [meter](meter.py) stops before the next request, not during one in progress. Its estimates are not hard caps or invoices. Per million tokens it counts $8 ordinary input, $0.40 cached reads, $10 cache writes and $40 output (including reasoning). Above 272,000 input tokens it doubles input rates and charges $60 for output. The API route caps each response at 32,768 output tokens.

### Optional host ChatGPT login

For text-only Freehands, Python Freehand and Codex trials, use an existing `freehands login` where permitted by your plan. The Bazel target above builds the helper on the host:

```bash
helper="$PWD/bazel-bin/examples/pilot_plan"
```

Add `--chatgpt-helper "$helper"` to the Harbor command or a paid PeerBench trial. Only the helper reads or refreshes the login. Never mount the helper or login directory in a task. This route uses shared quota, with no API-key fallback or per-response output cap. Costs are API-equivalent estimates. Keep the auth route fixed across comparisons.
