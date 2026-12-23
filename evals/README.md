# Evaluations

| Comparison | Protocol and results | Trial data |
|---|---|---|
| SQL and Auto vs Python Freehand and Codex | [DABstep](../docs/benchmarks.md#dabstep) | [36 trials](results/dabstep.csv) |
| Single-agent code modes vs Codex | [Harbor](../docs/benchmarks.md#single-agent-tasks) | [112 trials](results/harbor-code-modes.csv) |
| Shared-checkout code modes vs Codex | [PeerBench](../docs/benchmarks.md#peerbench) | [21 groups](results/peerbench-code-modes.csv) |
| Peering on vs off | [CooperBench pairs](../docs/benchmarks.md#peering-on-vs-off) | [30 groups](results/peering.csv) |

For SQL data analysis, use [DABstep](#dabstep-with-sql). For concurrent tasks, use the [PeerBench guide](peerbench/README.md). The [16-task matrix](#published-harbor-matrix) and the [26-task paired runner](#harbor-preflight) use different task selections.

## Setup

Run from the repository root in Bash on a dedicated Linux x86-64 Docker host with Python 3.12 in a virtual environment. Default checks need no API access.

```bash
python -m pip install 'harbor==0.28.0' 'aiohttp==3.14.*' python-dotenv zstandard
python -m unittest discover -s evals/tests

RUNS="${RUNS:-$HOME/benchmark-runs}"
mkdir -p "$RUNS"
bazel build -c opt //evals
```

Both suites default to the optimized Bazel bundle: headless host, all six workers, and bundled `clang_resources` (headers, sysroot and notices). Task containers do not need a host C++ SDK. The first build compiles LLVM; the host-only login helper is never copied into a task container.

Use `--binary PATH` or `FREEHANDS_BINARY` to override the host (keep workers, manifests and `clang_resources` beside it). An explicit `--tool cpp` never falls back to another mode.

For [auto mode](../docs/code-modes.md#auto-mode), add `--tool auto` to any matrix or runner below. This runs one Freehands arm with all six providers (verified at startup). `usage.jsonl` logs ordered `routes` per response (provider and action), while Harbor's `events.jsonl` records completed cells with exit code and duration.

Set `CODEX_VENDOR` to `vendor/x86_64-unknown-linux-musl` from `@openai/codex@0.178.0-linux-x64`. Both suites [verify](distribution.py) the Codex CLI, host and `rg` against pinned hashes when comparing against Codex.

## DABstep with SQL

[Adyen's DABstep](https://huggingface.co/datasets/adyen/DABstep) asks questions about payment data. This runs Freehands with the [DuckDB notebook](../code_modes/sql/README.md) on Harbor's [pinned default split](harbor/dabstep.py) (72 easy, 378 hard) and grades `/app/answer.txt` with the original verifier. Add `--codex "$CODEX_VENDOR"` for Codex, `--include-python` for [Python Freehand](#python-freehand-control), or both.

```bash
SQL=$(mktemp -d "$RUNS/sql-XXXXXX")
dab=(python -m evals.harbor.runner --dabstep --tasks "$SQL/tasks")
"${dab[@]}" --fetch             # download and validate all 450 tasks, no inference
"${dab[@]}" --only 1 178        # preflight one easy and one hard task
```

The first Docker build needs internet access. For a **paid** smoke run, export `OPENAI_API_KEY` or add `--chatgpt-helper "$helper"` for [host login](#optional-host-chatgpt-login):

```bash
"${dab[@]}" --only 1 178 --run "$SQL/smoke" --budget 5 &&
    python -m evals.harbor.export "$SQL/smoke" > "$SQL/smoke/results.csv"
```

To preflight the [nine published questions](../docs/benchmarks.md#dabstep), install `freehand-ai==0.1.6` and pass `--codex` and `--include-python` (append `--run "$SQL/comparison" --budget USD` for paid trials; replace `--codex ... --include-python` with `--tool auto` in a separate directory for the Auto arm):

```bash
"${dab[@]}" --only 8 21 38 178 1472 1513 1702 1819 2528 \
    --codex "$CODEX_VENDOR" --include-python --chatgpt-helper "$helper"
```

`--only` takes original numeric task IDs; omit it for the full split. The [budget and resume rules](#live-trials-and-accounting) apply.

## Published Harbor matrix

The [manifest](harbor/matrix.json) pins eight SWE-bench Verified and eight SWE-Gen Rust tasks by content reference and control-validated checksum. The [launcher](harbor/matrix.py) applies the [Rayon verifier correction](../docs/benchmarks.md#grading-notes) on download.

```bash
matrix=(python -m evals.harbor.matrix --tasks "$RUNS/swe16" --codex "${CODEX_VENDOR:?}")
"${matrix[@]}" --fetch  # download once and preflight, no inference
"${matrix[@]}"          # recheck existing tasks
```

For a **paid** run using [host login](#optional-host-chatgpt-login) (or export `OPENAI_API_KEY` and omit `--chatgpt-helper`):

```bash
"${matrix[@]}" --chatgpt-helper "$helper" --budget "${BUDGET:?}" --run "$RUNS/swe16-live"
```

By default each task runs the five coding modes (Bash, Starlark, OCaml, JavaScript, C++) and Codex in parallel with four CPUs each. Run Auto in a separate directory with `--tool auto` (or `--tool auto --only v22` for Flask). Timeouts, refusals or audit errors are recorded as `incomplete` rather than grading failures; review logs and resume remaining IDs with `--only` in a new directory.

### Python Freehand control

Install `freehand-ai==0.1.6` in the Harbor environment. Add `--include-python` to run all seven arms, or `--python-only` to run just Python Freehand (needs neither Freehands nor Codex):

```bash
python -m evals.harbor.matrix --tasks "$RUNS/swe16" --python-only --chatgpt-helper "$helper"
```

Add `--run NEW_DIRECTORY --budget USD` for live trials. With `--chatgpt-helper`, the meter relays Python's local HTTP requests over the same ChatGPT WebSocket transport used by Freehands and Codex; without it, the adapter uses its upstream API-key route.

## Harbor preflight

Set `TASKS` to a directory of ID symlinks (such as `v0`) pointing to extracted Harbor tasks matching [selection.json](harbor/selection.json) and [controls.json](harbor/controls.json) (only tasks where reference passed and no-op failed are eligible). Preflight validates checksums, binaries and the Docker bridge without downloading tasks:

```bash
pair=(python -m evals.harbor.runner --tasks "${TASKS:?}" --codex "${CODEX_VENDOR:?}")
"${pair[@]}" --only v0  # omit --only to check all 26
```

To audit local control jobs against [quotas.json](harbor/quotas.json), run `python -m evals.harbor.check_controls /path/to/jobs`.

The [adapter](harbor/agent.py) runs `freehands exec --json` in SELF mode. Two optional offline checks use scripted responses instead of a model:

```bash
FREEHANDS_TEST_IMAGE=ubuntu:24.04 python -m unittest evals.tests.test_notebook  # local image
python -m evals.tests.check_self_edit --tool ocaml "$TASKS/t7"  # real task, no grader
```

## Claude models

Add `--model claude-fable-5-2`, `--model claude-opus-5-6` or `--model claude-sonnet-5-6` to the Harbor matrix, the 26-task runner or DABstep. All run at the same high effort as the default `gpt-6.3-astra`. These runs cover Freehands only: Codex, Python Freehand, `--chatgpt-helper` and PeerBench are not supported.

Requests go through [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) **8.1.36 or newer** on the Docker host. Configure an Anthropic **API key**, a separate client key and `cloak.mode: never`, and bind the proxy to loopback so task containers cannot reach it:

```yaml
config-version: 8
server: {host: "127.0.0.1", port: 8317}
access: {api-keys: ["<client-key>"]}
api-keys:
  claude:
    - name: anthropic
      keys:
        - api-key: "<anthropic-api-key>"
          cloak: {mode: "never"}
```

Only the proxy holds the Anthropic key, and only the meter holds the client key. Containers get the usual per-trial token. Preflight as below, then add `--run` and `--budget` for a **paid** run. Start with one cheap task:

```bash
export CLIPROXYAPI_KEY="<client-key>"   # --proxy-url overrides http://127.0.0.1:8317/v1
claude=(--model claude-opus-5-6)

python -m evals.harbor.matrix --tasks "$RUNS/swe16" "${claude[@]}" --tool auto --only v22 \
    --run "$RUNS/opus-smoke" --budget 2

python -m evals.harbor.matrix --tasks "$RUNS/swe16" "${claude[@]}" --tool auto   # or --tool ocaml
"${dab[@]}" "${claude[@]}" --only 8 21 38 178 1472 1513 1702 1819 2528           # SQL; add --tool auto for Auto
```

The matrix requires `--tool` for Claude models. Give each model and mode its own run directory. `--budget` covers one run, so split a total limit between them.

| USD per million tokens | Uncached input | Cached input | Output |
|---|---:|---:|---:|
| `claude-fable-5-2` | 10.00 | 0.20 | 40.00 |
| `claude-opus-5-6` | 5.00 | 0.20 | 20.00 |
| `claude-sonnet-5-6` | 2.50 | 0.10 | 10.00 |

- **Costs are upper estimates.** The proxy reports cache writes as ordinary input, so all uncached input is charged at the 5-minute write rate, which `freehands exec` uses by default. The base input rates are $8, $4 and $2. There is no long-context surcharge.
- **Reasoning tokens are recorded as unknown.** The proxy only guesses them; output tokens already include them.
- **The model is recorded** in `usage.jsonl`, the matrix `results.csv` and exports.
- **Live runs first check the proxy's model list.** This is free, but it cannot confirm the proxy version, cloaking or which Anthropic credential is in use.

## Live trials and accounting

**Live trials consume API credits or subscription quota.** Keep raw runs outside Git—logs can contain prompts, commands, credentials and model output. Set `OPENAI_API_KEY` on the host or use [host login](#optional-host-chatgpt-login). Only temporary tokens enter containers; run on an isolated host.

```bash
OUT=$(mktemp -d "$RUNS/harbor-XXXXXX")
"${pair[@]}" --only v0 --run "$OUT" --budget 5 &&
    python -m evals.harbor.export "$OUT" > "$OUT/results.csv"
```

The 26-task runner runs serially (`--override-cpus N` sets CPUs per agent; `--include-python` adds Python Freehand). Resume between trials with the same command, directory and binaries; partial jobs or token mismatches stop the run for inspection.

The [meter](meter.py) stops before the next request (not mid-request) and concurrent requests can overshoot `--budget`. For the default model, estimates use $8/M input, $0.40/M cached read, $10/M cache write, and $40/M output including reasoning (above 272k input tokens: doubled input rates and $60/M output). The API route caps responses at 32,768 output tokens.

### Optional host ChatGPT login

For text-only Freehands, Python Freehand and Codex trials, you can use an existing `freehands login` where permitted by your plan. `bazel build -c opt //evals` builds the host helper:

```bash
helper="$PWD/bazel-bin/examples/pilot_plan"
```

Pass `--chatgpt-helper "$helper"` to Harbor or PeerBench commands. Only the helper reads or refreshes the login; never mount the helper or login directory in a task container. Keep the auth route fixed across comparisons.
