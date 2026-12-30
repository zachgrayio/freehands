# Evaluations

| Comparison | Protocol and results | Trial data |
|---|---|---|
| Rust and Blood hosts | [Linux build, CPU, memory & latency measurements](host-benchmarks.md) | [540 trials](results/host-linux-750de00.csv) |
| SQL, Bash, OCaml, Blood, Python and Auto vs Python Freehand and Codex | [DABstep](../docs/benchmarks.md#dabstep) | [72 trials](results/dabstep.csv) |
| Single-agent code modes vs Codex | [Harbor](../docs/benchmarks.md#single-agent-tasks) | [144 trials](results/harbor-code-modes.csv) |
| Shared-checkout code modes vs Codex | [PeerBench](../docs/benchmarks.md#peerbench) | [24 groups](results/peerbench-code-modes.csv) |
| Peering on vs off | [CooperBench pairs](../docs/benchmarks.md#peering-on-vs-off) | [55 groups](results/peering.csv) |

For data analysis with SQL or Python, use [DABstep](#dabstep-with-sql). For concurrent tasks, use the [PeerBench guide](peerbench/README.md). The [16-task matrix](#published-harbor-matrix) and the [26-task paired runner](#harbor-preflight) use different task selections.

## Setup

Run from the repository root in Bash on a dedicated Linux x86-64 Docker host with Python 3.12 in a virtual environment. Default checks need no API access.

```bash
python -m pip install 'harbor==0.28.0' 'aiohttp==3.14.*' python-dotenv zstandard
python -m unittest discover -s evals/tests

RUNS="${RUNS:-$HOME/benchmark-runs}"
mkdir -p "$RUNS"
bazel build -c opt //evals
```

Both suites default to the optimized Bazel bundle: headless host, bundled workers, and bundled `clang_resources` (headers, sysroot and notices). Task containers do not need a host C++ SDK. The first build compiles LLVM; the host-only login helper is never copied into a task container.

The Harbor Python arm also stages `bazel-bin/evals/python.tar.gz`. This benchmark-only archive contains the production worker, its native extension, CPython from the shipped mise lock and the locked NumPy and Polars wheels. Each task installs a private venv offline before timing starts. It does not use the task's Python or the host's site-packages. To build only what this arm needs:

```bash
bazel build -c opt //src/bin:terminal //evals:python_bundle //examples:pilot_plan
```

Use `--binary PATH` or `FREEHANDS_BINARY` to override the host (keep workers, manifests and `clang_resources` beside it). An explicit `--tool cpp` never falls back to another mode.

For [auto mode](../docs/code-modes.md#auto-mode), add `--tool auto` to any matrix or runner below. This runs one Freehands arm with all seven bundled providers (verified at startup). `usage.jsonl` logs ordered `routes` per response (provider and action), while Harbor's `events.jsonl` records completed cells with exit code and duration.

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

For Freehands Python, use `--tool python`, **not** `--include-python`. For example, after fetching the tasks:

```bash
"${dab[@]}" --tool python --only 8 21 38 178 1472 1513 1702 1819 2528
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

By default each task runs the seven coding modes (Bash, Starlark, OCaml, JavaScript, C++, Blood, Python) and Codex in parallel with four CPUs each. Select a single provider without Codex using `python -m evals.harbor.matrix --tasks "$RUNS/swe16" --tool python` (add `--only v22` for Flask). Run Auto in a separate directory with `--tool auto` (or `--tool auto --only v22` for Flask). Timeouts, refusals or audit errors are recorded as `incomplete` rather than grading failures; review logs and resume remaining IDs with `--only` in a new directory.

### Python Freehand control

Install `freehand-ai==0.1.6` in the Harbor environment. Add `--include-python` to also run the separate `freehand-ai` control (`freehand` in matrix CSVs, distinct from the native `python` arm), or `--python-only` to run just Python Freehand (needs neither Freehands nor Codex):

```bash
python -m evals.harbor.matrix --tasks "$RUNS/swe16" --python-only --chatgpt-helper "$helper"
```

Add `--run NEW_DIRECTORY --budget USD` for live trials. With `--chatgpt-helper`, the meter relays Python's local HTTP requests over the same ChatGPT WebSocket transport used by Freehands and Codex; without it, the adapter uses its upstream API-key route.

## Blood prompt comparison

`python -m evals.blood` validates 32 single-site lookups; add `--batch` for
16 multi-site tasks. Neither command calls a model. Both read four pinned
Rust files from Git (`0aed074`, fetch history if needed) and generate exact
numeric answers. These are short read-only tasks, not a substitute for SWE.

For a **live** paired run, use the Harbor venv, a local `ubuntu:24.04` image,
Linux Docker bridge, system CA bundle and the [host helper](#optional-host-chatgpt-login).
Stage two bundles with identical optimized host binaries, each with its own
`freehands_blood` and `code_modes/blood.toml` alongside. The worker embeds
the prompt, so swapping only the manifest does not test a prompt change.

```bash
pair=(python -m evals.blood --binary "$control/terminal" "$candidate/terminal"
      --chatgpt-helper "$helper" --budget 0.30 --repeats 2)
"${pair[@]}" --run "$RUNS/blood-single"
"${pair[@]}" --batch --run "$RUNS/blood-multi"
```

Each pair alternates which arm goes first by task and repetition. The default
is one pair at a time (`--jobs`); each attempt gets a fresh container and
session. Only public fixtures, runtime files and CA roots are mounted read-only;
the scratch home is disposable. These runs consume subscription quota. The
budget is a per-attempt API-equivalent stop threshold, not a hard cap. Keep
outputs private and outside the checkout, and inspect any unresolved usage
before starting a new run.

Join `results.csv` on `repeat,task` within each suite (0 = control, 1 = candidate
in `arm`). `correct` grades the final answer independently of cell execution.
`first_syntax_ok` requires an eval/inspect and no first-cell syntax rejection;
`first_ok` also requires exit zero. `recovered` counts failed cells immediately
followed by an exit-zero cell, not necessarily the same operation. `raw`,
`rg`, `shell` and helper counts are overlapping source-pattern estimates per
cell, not executed-command counts. `raw` includes any raw literal, not just
regexes. `escapes` counts parser diagnostics, not inferred backslashes. Compare
rates per cell **and** task outcomes; report calls, input/cached/output tokens,
wall seconds (including container startup) and estimated USD separately.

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

## Live trials and accounting

**Live trials consume API credits or subscription quota.** Keep raw runs outside Git—logs can contain prompts, commands, credentials and model output. Set `OPENAI_API_KEY` on the host or use [host login](#optional-host-chatgpt-login). Only temporary tokens enter containers; run on an isolated host.

```bash
OUT=$(mktemp -d "$RUNS/harbor-XXXXXX")
"${pair[@]}" --only v0 --run "$OUT" --budget 5 &&
    python -m evals.harbor.export "$OUT" > "$OUT/results.csv"
```

The 26-task runner runs serially (`--override-cpus N` sets CPUs per agent; `--include-python` adds Python Freehand). Resume between trials with the same command, directory and binaries; partial jobs or token mismatches stop the run for inspection.

The [meter](meter.py) stops before the next request (not mid-request) and concurrent requests can overshoot `--budget`. Estimates use $8/M input, $0.40/M cached read, $10/M cache write, and $40/M output including reasoning (above 272k input tokens: doubled input rates and $60/M output). The API route caps responses at 32,768 output tokens.

### Optional host ChatGPT login

For text-only Freehands, Python Freehand and Codex trials, you can use an existing `freehands login` where permitted by your plan. `bazel build -c opt //evals` builds the host helper:

```bash
helper="$PWD/bazel-bin/examples/pilot_plan"
```

Pass `--chatgpt-helper "$helper"` to Harbor or PeerBench commands. Only the helper reads or refreshes the login; never mount the helper or login directory in a task container. Keep the auth route fixed across comparisons.
