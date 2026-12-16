# Freehand Rust vs. assistant1 and Codex

**Native Linux pilot:** [26 matched tasks](evals/native-linux-pilot.md) · [Reproduce the context audit offline](evals/compaction-repro.md) · [Legacy comparison](evals/native-linux-legacy.md)

**Primary result: both Rust modes passed 5 of 9 tasks.** All five arms passed the four tasks with complete measurements in every arm. On those four, the Rust and Python assistants took about as long as Codex and used roughly half its normalized token cost. This sample does not establish a Rust speedup.

[Per-task results and intervals](evals/tables.md) · [Sanitized trial metrics](evals/results.json) · [Reproduction instructions](evals/README.md)

## What ran

- **New:** 18 Rust trials, one each in `self` and `api` memory modes on nine tasks from `terminal-bench-sample@2.0`. The Rust host worker used the Responses WebSocket, an API key and one Bash tool. Neither arm used the ChatGPT plan. `self` maintained an editable transcript. `api` used stored Responses and `previous_response_id`.
- **Historical:** 27 matching trials from the original `assistant1` `smoke3` and `rest7` Harbor directories. These are not fresh Python or Codex reruns. I checked the model and effort in the saved configs and recomputed the metrics from the individual trial files. The original report used ten tasks. This comparison omits `fix-code-vulnerability` from **all** arms, so the denominators differ.
- **Environment:** Debian Linux, Docker 29.9.2, Harbor 0.28.0, three concurrent trials per Rust job, `openai/gpt-6.3-astra` at `medium`. Rust 1.99.1, Cargo dev profile. The Python reference used HTTP/2. The Rust agent ran outside the container and delegated commands to Harbor. Local history was mirrored only for `self`.
- **Scoring:** Harbor reward ≥ 1 is a pass. Setup errors, worker failures and zero rewards count against the primary score. Missing resource measurements are **not** zero-cost or zero-time trials. Means below exclude exceptions. Cost is normalized at $10 per million uncached input tokens, $1 cached, $50 output, not actual billing. Time is Harbor's `agent_execution` window, not image setup or verification. Cache hit rate is total cached divided by total input tokens.

## Primary scorecard

| Arm | Pass | Wilson 95% interval | Exceptions | Measured | Mean flat cost | Mean execution |
|---|---:|---:|---:|---:|---:|---:|
| Rust self | 5/9 | 27–81% | 1 | 8 | $0.154 | 54.7 s |
| Rust API | 5/9 | 27–81% | 1 | 8 | $0.169 | 56.4 s |
| assistant1 self | 5/9 | 27–81% | 0 | 9 | $0.154 | 76.5 s |
| assistant1 API | 6/9 | 35–88% | 0 | 9 | $0.153 | 52.3 s |
| Codex | 5/9 | 27–81% | 4 | 5 | $0.381 | 47.5 s |

**Do not compare the raw time means as if all arms finished the same tasks.** For example, Rust self spent 174 seconds on SQLite before disconnecting. Excluding that exception removes one of the slowest trials from its time mean. The earlier Python report included setup failures in some resource averages. This report uses measurements from completed runs only.

## Like-for-like results

All five arms passed `build-cython-ext`, `log-summary-date-ranges`, `polyglot-c-py` and `regex-log`. These are the only tasks with complete measurements and a functioning verifier across all five arms.

| Arm | Pass | Flat cost/task | Input tokens/task | Output tokens/task | Cache | Execution |
|---|---:|---:|---:|---:|---:|---:|
| Rust self | 4/4 | $0.193 | 53,493 | 1,441 | 86.0% | 46.9 s |
| Rust API | 4/4 | $0.203 | 52,886 | 1,647 | 85.9% | 44.6 s |
| assistant1 self | 4/4 | $0.199 | 47,645 | 1,470 | 81.9% | 45.5 s |
| assistant1 API | 4/4 | $0.205 | 52,458 | 1,532 | 83.9% | 45.4 s |
| Codex | 4/4 | $0.385 | 163,136 | 1,513 | 90.1% | 46.5 s |

- **Cost:** Rust self was 49.8% below Codex and Rust API 47.4% below Codex on this common subset. Both Rust arms used about one-third as many input tokens. Output tokens were similar. All four tasks favored Rust over Codex on normalized cost, but four tasks are too few to generalize.
- **Language and transport:** Across eight measured Rust–Python pairs per mode, the mean Rust-minus-Python cost differences were −$0.010 (`self`) and +$0.010 (`api`). Both paired intervals included zero. The corresponding time differences were −9.7 s and +0.9 s, also inconclusive. These are end-to-end comparisons, not microbenchmarks. Language, transport, model choices during execution and cache conditions all vary.
- **Memory:** On seven measured Rust pairs, self cost $0.016 less and took 2.8 s longer on average. Both intervals included zero. Self spent 3.95 s per measured trial on synchronization. Rust self edited the chess transcript once and passed. The original Python self trial also edited it once and failed. One example does not isolate the effect of editable memory.

## What went wrong

1. **Long-running tools exposed a WebSocket lifetime issue.** Rust self lost its socket after a 164.2 s SQLite build. Rust API lost its socket after an 87.1 s tool in the chess trial. The worker logs show `WebSocket closed` and neither trial reported final usage to Harbor. The timings suggest idle expiry but do not prove a specific provider timeout. The current code replaces a socket after 60 s idle, before sending a new request. It does not replay a request after a connection failure. A pending steer still needs the original connection. A loopback regression test exercises pre-send rotation.
2. **The QEMU checks did not run successfully.** Both Rust and both Python arms received zero on both QEMU tasks. In all eight cases the verifier log reports `uv: command not found` after Debian package download failures. This is not evidence that QEMU failed to start. Removing these two tasks from every arm gives Rust self 5/7, Rust API 5/7, Python self 5/7, Python API 6/7, Codex 5/7. Keep these sensitivity scores separate from the official raw rewards.
3. **Git deployment remained a real failure.** Both Rust modes failed the verifier's `test_hello_html_exists` check. Both Python arms also scored zero. No claim about the exact cause follows from the assertion alone.
4. **Codex had four historical installation errors.** Two setup timeouts and two nonzero installation exits left only five measured Codex tasks. The host-side Rust and Python workers avoided in-container agent installation. This does not make the Codex errors evidence of inferior task-solving ability.

## Post-fix diagnostics (not included in the primary scores)

I ran one new trial for each disconnected arm/task pair, using the updated worker, the same model and effort, and fresh containers. [Diagnostic measurements](evals/recheck.json) are separate from `results.json`.

| Trial | Original longest tool | Recheck longest tool | Recheck reward | Flat cost | Execution |
|---|---:|---:|---:|---:|---:|
| Rust self · `sqlite-with-gcov` | 164.2 s | 18.1 s | 1 | $0.067 | 46.7 s |
| Rust API · `chess-best-move` | 87.1 s | 5.1 s | 1 | $0.112 | 35.4 s |

Both passed, but **neither rerun reproduced the long idle interval**. The loopback test verifies socket rotation. These two live runs demonstrate that both tasks can pass, not that rotation caused the improvement. Treating selective reruns as a new 6/9 score would bias the comparison.

## Next experiment

First pin the QEMU verifier dependencies. Confirm that the checks can run on a known-good environment before spending more model tokens. Then run every arm again on the same task versions, with multiple trials per task and randomized order. Record a controlled idle pause in a transport-only check. Hold the prompt and transport constant before attributing differences to Python versus Rust.
