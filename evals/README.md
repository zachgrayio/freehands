# Harbor comparison

`examples/harbor.rs` runs the Rust agent on the host. `harbor_agent.py` is the Python API adapter for Harbor 0.28.0, not an alternative implementation of the agent. Model commands only run via `environment.exec` in the task container. For local memory, the bridge copies the transcript into the container and checks the hash after each command. The Rust worker keeps logs on the host. Do not publish raw session or trial directories. The worker defaults to 1,000 model steps per task. Pass a positive integer as the Harbor agent argument `max_turns` to change this limit.

To compare serial and parallel reads, set `FREEHAND_PARALLEL_READS=1` (default) or `FREEHAND_PARALLEL_READS=4` before starting Harbor. The agent argument `max_parallel_reads` overrides the environment. Both runs use the same Bash schema and prompt.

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
OUT="$RUNS/freehand-rust-9"
bash evals/run_eval.sh "$OUT"

# Historical baseline layout: {smoke3,rest7}/{assistant1-self,assistant1-api,codex}/<job>/<trial>/result.json
python3 evals/summarize.py --extract "$OUT" --reference "$RUNS" > "$RUNS/freehand-results.json"
```

Review the output before replacing `evals/results.json`. Extraction refuses missing or duplicate trials. The official dataset is not vendored. This experiment only uses the nine tasks explicitly listed in `run_eval.sh`. The Python and Codex numbers are from prior trials, not re-executions. Reruns of this checkout include the WebSocket idle-rotation fix described in [the results](../EVAL_RESULTS.md).

## Disconnect-only diagnostic (optional, also paid)

The recorded primary worker predates the 60-second idle socket rotation. The diagnostic used a separate build and output directory. With the original raw runs present, supply their path as the second argument to select only the mode/task pairs whose worker log contains `Error: WebSocket closed`:

```sh
PREVIOUS="$RUNS/freehand-rust-9"
RECHECK="$RUNS/freehand-rust-recheck"
CARGO_TARGET_DIR="$RUNS/diagnostic-build" bash evals/run_eval.sh "$RECHECK" "$PREVIOUS"
python3 evals/summarize.py --diagnostic "$RECHECK"
```

Each diagnostic trial starts a new session. It does not replay the interrupted transcript or guarantee that the model chooses the same tools. Do not substitute diagnostic scores into the primary report.
