# Code modes vs Codex

We compared five fixed Freehands code modes and [Auto](collaborative-notebooks.md#auto-mode) with Codex CLI 0.178.0 on [single-agent tasks](#single-agent-tasks) and [shared-checkout scenarios](#peerbench). For [DABstep](#dabstep), we compared Freehands SQL and Auto with Python Freehand and Codex. The separate [peering on/off experiment](peering.md#peering-benchmark) compares two Freehands configurations, not Freehands with Codex.

These comparisons used GPT-6.3-Astra at high reasoning effort with ChatGPT authentication. We report one trial per configuration and problem. Concurrent groups shared a host. These results describe the selected tasks and schedules; they do not estimate run-to-run variation.

- **Time** excludes setup and grading. Totals use unrounded measurements.
- **Input** includes cached tokens. **Output** includes reasoning tokens; do not add them again.
- **Cost** estimates use API prices in USD, not subscription charges. **Bold** marks the highest pass rate or lowest resource use when results differ.

## Single-agent tasks

We ran [112 trials](../evals/results/harbor-code-modes.csv) with [Harbor](../evals/README.md) 0.28. Each trial used a fresh four-CPU container. Freehands used SELF mode without peering. The original four modes (`7be4953`) and Codex ran in parallel on one task at a time. C++ ran later in four batches of four tasks with the same pins, a release headless host and the Bazel `-c opt` worker from `5fdae85` with managed jobs. Auto ran in overlapping batches on the Bazel `-c opt` headless build (host SHA-256 prefix `a36bbc662146`). It used the same routing prompt and six providers across all panels. The three initial checks (Flask, Rayon and thiserror) count once. Differences include build and schedule, not just language.

### Outcomes on all 16 tasks

A pass requires both a completed run and a passing grade. Timeouts and provider refusals count against the pass rate but are not grading failures.

| Code mode | Pass rate | Failed grading | Timeouts | Refusals |
|---|---:|---:|---:|---:|
| Bash | 10/16 (62.5%) | 4 | 1 | 1 |
| Starlark | 11/16 (68.75%) | 4 | 1 | 0 |
| OCaml | **13/16 (81.25%)** | 3 | 0 | 0 |
| JavaScript | 10/16 (62.5%) | 4 | 1 | 1 |
| C++ | 10/16 (62.5%) | 4 | 1 | 1 |
| Auto | 11/16 (68.75%) | 4 | 1 | 0 |
| Codex | 10/16 (62.5%) | 4 | 1 | 1 |

### Resource use on the 14 shared completions

This comparison includes grading failures. It excludes Tauri and Tree-sitter because interrupted attempts have incomplete usage data. The one-pass difference here reflects a [Requests grading issue](#grading-notes).

| Code mode | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 10/14 (71.4%) | 2502.3 s | 221 | **5,776,255** | 73,604 | 22,932 | $9.39 |
| Starlark | 10/14 (71.4%) | 2321.9 s | 286 | 7,935,570 | 76,834 | 21,751 | $9.67 |
| OCaml | **11/14 (78.6%)** | **2138.6 s** | **211** | 6,138,903 | **71,773** | **19,342** | $8.93 |
| JavaScript | 10/14 (71.4%) | 2275.6 s | 239 | 7,291,698 | 76,842 | 25,054 | $9.72 |
| C++ | 10/14 (71.4%) | 2385.9 s | 252 | 6,528,627 | 77,012 | 23,109 | $8.78 |
| Auto | 10/14 (71.4%) | 2259.7 s | 226 | 6,106,964 | 75,828 | 26,017 | **$8.66** |
| Codex | 10/14 (71.4%) | 2504.8 s | 339 | 14,219,620 | 82,496 | 19,791 | $13.29 |

### Resource use on the 10 tasks all configurations passed

| Code mode | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 10/10 (100%) | 1321.3 s | **130** | **3,040,057** | **39,303** | 10,130 | $5.31 |
| Starlark | 10/10 (100%) | 1317.1 s | 168 | 4,145,844 | 42,239 | 10,640 | $5.38 |
| OCaml | 10/10 (100%) | 1368.4 s | 139 | 4,041,285 | 43,619 | 10,154 | $5.65 |
| JavaScript | 10/10 (100%) | 1316.2 s | 149 | 4,283,352 | 42,372 | 10,850 | $5.64 |
| C++ | 10/10 (100%) | 1399.5 s | 156 | 3,831,035 | 43,436 | 11,699 | $5.19 |
| Auto | 10/10 (100%) | **1312.1 s** | 147 | 3,651,940 | 41,957 | 12,660 | **$5.03** |
| Codex | 10/10 (100%) | 1316.9 s | 182 | 6,812,816 | 42,590 | **10,069** | $7.01 |

### Results by task

Times are in seconds. `F` means the run finished but failed grading. Bold marks the fastest passing run.

| Suite | Task | Bash | Starlark | OCaml | JavaScript | C++ | Auto | Codex |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| SWE-bench Verified | Flask #5014 | 34.1 | 33.5 | 40.3 | 36.4 | **30.6** | 34.6 | 40.2 |
| SWE-bench Verified | Sphinx #9281 | 52.0 | 82.2 | 79.8 | 50.9 | 56.5 | **45.0** | 61.0 |
| SWE-bench Verified | scikit-learn #14629 | 69.3 | **65.2** | 66.9 | 88.1 | 70.7 | 85.8 | 88.5 |
| SWE-bench Verified | Astropy #14096 | **41.4** | 73.3 | 44.0 | 52.2 | 49.8 | 46.5 | 76.7 |
| SWE-bench Verified | Matplotlib #22871 | 43.3 | 43.1 | **37.4** | 39.1 | 39.3 | 46.8 | 46.9 |
| SWE-bench Verified | Requests #6028 | 279.5 F | 99.9 F | **55.6** | 52.2 F | 64.1 F | 58.2 F | 153.8 F |
| SWE-bench Verified | SymPy #14248 | 326.9 F | 323.2 F | 277.2 F | 313.9 F | 347.3 F | 306.4 F | 225.7 F |
| SWE-bench Verified | Pylint #4551 | 332.6 F | 317.1 F | 227.2 F | 370.3 F | 323.6 F | 310.5 F | 371.1 F |
| SWE-Gen Rust | nom #747 | 42.1 | 41.0 | 45.5 | 38.4 | 36.5 | **34.9** | 52.0 |
| SWE-Gen Rust | Rayon #304 | **237.6** | 241.4 | 243.4 | 247.9 | 264.2 | 248.5 | 281.2 |
| SWE-Gen Rust | thiserror #399 | 198.4 | 182.8 | 152.8 | **151.2** | 185.1 | 184.7 | 169.5 |
| SWE-Gen Rust | rustls #2274 | 242.0 F | 264.7 F | 210.1 F | 223.0 F | 251.4 F | 272.5 F | 437.2 F |
| SWE-Gen Rust | mdBook #2553 | 205.2 | **177.8** | 231.7 | 213.0 | 250.7 | 253.2 | 201.4 |
| SWE-Gen Rust | Cargo #16585 | 397.9 | 377.0 | 426.4 | 398.9 | 416.2 | 332.2 | **299.5** |
| SWE-Gen Rust | Tauri #13661 | Timeout | Timeout | **538.0** | Timeout | Timeout | Timeout | Timeout |
| SWE-Gen Rust | Tree-sitter #5276 | Refused | 286.9 | 329.2 | Refused | Refused | **213.5** | Refused |

### Grading notes

- **Requests:** All seven patches passed both target tests. Six failed an unrelated check against a stale temporary copy of a test file. We reproduced the failure with the official test patch alone and kept the recorded scores. Excluding Requests, all configurations passed 10 of 13 matched tasks.
- **Rayon:** The original verifier passed both the reference and an unchanged checkout. We corrected two Cargo paths in the verifier and confirmed that only the reference passed before scoring the agents.
- **Tauri:** The verifier checked only for two method names. Even the timed-out checkouts passed that check. Auto hit the 600-second deadline. Its CSV row records metered usage up to interruption, not a completed run.
- **Common failures:** All seven configurations missed the expected matrix rendering in SymPy, the `get_annotation` helper in Pylint and one certificate negotiation assertion in rustls.

## PeerBench

We ran three scenarios with an $8 stop threshold per agent. [All 21 groups](../evals/results/peerbench-code-modes.csv) finished, for 56 agent runs. Each group had a fresh checkout, six CPUs and 12 GiB of memory.

The original four Freehands modes used ACP (`511d80c` with the headless install changes from `162786f`). C++ (`5ad43ae`) and Auto ran later via synchronized `exec` on optimized Bazel headless builds, with identical source archives and tickets. Their peered Chi runs also appear in the [on/off comparison](peering.md#benchmark-details). Freehands agents shared peer discovery but not interpreters. Codex processes shared only the checkout. The [harness](../evals/peerbench/README.md) graded each group's final tree.

All configurations passed the same checks. On Chi, each produced one comma-separated `Allow` header instead of the two separate values the grader expected. Scenario time ends when the last agent finishes. Calls, tokens and costs sum all participants.

| Scenario | Agents | Checks passed | Bash | Starlark | OCaml | JavaScript | C++ | Auto | Codex |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| CooperBench: Chi #56 methods | 2 | 1/2 | 484.15 s | 545.29 s | 514.06 s | **359.02 s** | 589.92 s | 451.19 s | 406.51 s |
| Solari surface | 3 | 4/4 | 433.95 s | 379.78 s | **375.43 s** | 455.55 s | 452.05 s | 417.78 s | 390.89 s |
| Reqwest middleware | 3 | 4/4 | 313.65 s | **296.26 s** | 302.74 s | 349.96 s | 523.18 s | 364.84 s | 329.31 s |

| Code mode | Checks passed | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 9/10 (90%) | 1231.75 s | 257 | 8,362,370 | 101,330 | 34,780 | $11.15 |
| Starlark | 9/10 (90%) | 1221.33 s | 251 | 7,641,425 | 98,658 | 36,560 | $10.52 |
| OCaml | 9/10 (90%) | 1192.23 s | **207** | **6,849,330** | 96,413 | 31,212 | **$10.14** |
| JavaScript | 9/10 (90%) | 1164.53 s | 224 | 7,448,741 | 93,038 | 33,155 | $10.33 |
| C++ | 9/10 (90%) | 1565.15 s | 304 | 10,611,138 | 99,871 | **25,820** | $12.06 |
| Auto | 9/10 (90%) | 1233.81 s | 233 | 7,865,924 | 92,841 | 26,651 | $10.53 |
| Codex | 9/10 (90%) | **1126.71 s** | 310 | 13,694,218 | **90,728** | 29,078 | $12.75 |

### OCaml, C++ and Auto relative to Codex

These rows compare OCaml and the later C++ and Auto runs with the same Codex baseline. The fully solved subset excludes Chi, the only scenario with a failed check. Negative values mean less time, fewer tokens or lower cost.

| Code mode | Scenarios | Freehands | Codex | Wall time | Input tokens | Estimated cost |
|---|---|---:|---:|---:|---:|---:|
| OCaml | All 3 | 1192.23 s | 1126.71 s | +5.8% | -50.0% | -20.5% |
| OCaml | 2 fully solved | 678.17 s | 720.20 s | -5.8% | -49.7% | -23.5% |
| C++ | All 3 | 1565.15 s | 1126.71 s | +38.9% | -22.5% | -5.4% |
| C++ | 2 fully solved | 975.23 s | 720.20 s | +35.4% | -15.0% | -2.3% |
| Auto | All 3 | 1233.81 s | 1126.71 s | +9.5% | -42.6% | -17.4% |
| Auto | 2 fully solved | 782.62 s | 720.20 s | +8.7% | -39.7% | -16.7% |

This compares clients, not the effect of enabling peering. For that question see the [same-build peered vs unpeered pairs](peering.md#peering-benchmark).

## DABstep

We selected three easy and six hard questions from [Adyen's DABstep](https://huggingface.co/datasets/adyen/DABstep) to cover lookups, grouped aggregates and fee calculations. This is a pilot, not a score on the full 450-question split. The [Harbor runner](../evals/README.md#dabstep-with-sql) checked the same seven input files for each agent and graded `answer.txt` with the original verifier.

| Agent | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Codex CLI 0.178.0 | 8/9 (88.9%) | 306.5 s | 53 | 761,628 | 7,904 | **104** | $1.274 |
| Freehand (Python) 0.1.6 | 8/9 (88.9%) | 265.3 s | 53 | **217,414** | 6,690 | 236 | **$0.947** |
| Freehands SQL | 8/9 (88.9%) | 250.0 s | **46** | 236,683 | **5,428** | 361 | $0.971 |
| Freehands Auto | 8/9 (88.9%) | **224.1 s** | 58 | 370,188 | 5,660 | 312 | $0.980 |

The [36 trials](../evals/results/dabstep.csv) ran serially. We reused Codex results for questions 8, 38, 1472, 1702 and 2528 from the initial pilot. We used those five questions to refine the SQL prompt and worker, then reran all five with the final [DuckDB notebook](../code_modes/sql/README.md) (`e274e18`, Bazel `-c opt`) and Python Freehand. All three agents ran on the four additional questions. The SQL time for 1819 includes an API timeout and retry.

We refined Auto's routing prompt on these same questions, so this is not a held-out evaluation. The revised prompt recommends SQL for tabular work but exposes all six providers. Auto started every question in SQL and used it for 43 of 49 tool calls.

All four configurations missed 1472. They returned the same 40 explicit fee matches. Treating empty lists as unrestricted criteria reproduces the reference set of 429 IDs. The supplied manual specifies this behavior for nulls but does not mention empty lists.
