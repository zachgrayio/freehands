# Code modes vs Codex

We compared four Freehands code modes with Codex CLI 0.178.0 on [single-agent tasks](#single-agent-tasks) and [shared-checkout scenarios](#peerbench). The separate [peering on/off experiment](peering.md#peering-benchmark) compares two Freehands configurations, not Freehands with Codex.

Both comparisons used GPT-6.3-Astra at high reasoning effort with ChatGPT authentication. Each configuration ran once per problem. Concurrent groups shared a host. These results describe the selected tasks and schedules; they do not estimate run-to-run variation.

- **Time** excludes setup and grading. Totals use unrounded measurements.
- **Input** includes cached tokens. **Output** includes reasoning tokens; do not add them again.
- **Cost** estimates use API prices in USD, not subscription charges. **Bold** marks the highest pass rate or lowest resource use when results differ.

## Single-agent tasks

We ran [80 trials](../evals/results/harbor-code-modes.csv) with [Harbor](../evals/README.md) 0.28. Each trial used a fresh four-CPU container. Freehands ran at `7be4953` in SELF mode without peering. We ran the five configurations in parallel on one task at a time.

### Outcomes on all 16 tasks

A pass requires both a completed run and a passing grade. Timeouts and provider refusals count against the pass rate but are not grading failures.

| Code mode | Pass rate | Failed grading | Timeouts | Refusals |
|---|---:|---:|---:|---:|
| Bash | 10/16 (62.5%) | 4 | 1 | 1 |
| Starlark | 11/16 (68.75%) | 4 | 1 | 0 |
| OCaml | **13/16 (81.25%)** | 3 | 0 | 0 |
| JavaScript | 10/16 (62.5%) | 4 | 1 | 1 |
| Codex | 10/16 (62.5%) | 4 | 1 | 1 |

### Resource use on the 14 shared completions

This comparison includes grading failures. It excludes Tauri and Tree-sitter because interrupted attempts have incomplete usage data. The one-pass difference here reflects a [Requests grading issue](#grading-notes).

| Code mode | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 10/14 (71.4%) | 2502.3 s | 221 | **5,776,255** | 73,604 | 22,932 | $9.39 |
| Starlark | 10/14 (71.4%) | 2321.9 s | 286 | 7,935,570 | 76,834 | 21,751 | $9.67 |
| OCaml | **11/14 (78.6%)** | **2138.6 s** | **211** | 6,138,903 | **71,773** | **19,342** | **$8.93** |
| JavaScript | 10/14 (71.4%) | 2275.6 s | 239 | 7,291,698 | 76,842 | 25,054 | $9.72 |
| Codex | 10/14 (71.4%) | 2504.8 s | 339 | 14,219,620 | 82,496 | 19,791 | $13.29 |

### Resource use on the 10 tasks all configurations passed

| Code mode | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 10/10 (100%) | 1321.3 s | **130** | **3,040,057** | **39,303** | 10,130 | **$5.31** |
| Starlark | 10/10 (100%) | 1317.1 s | 168 | 4,145,844 | 42,239 | 10,640 | $5.38 |
| OCaml | 10/10 (100%) | 1368.4 s | 139 | 4,041,285 | 43,619 | 10,154 | $5.65 |
| JavaScript | 10/10 (100%) | **1316.2 s** | 149 | 4,283,352 | 42,372 | 10,850 | $5.64 |
| Codex | 10/10 (100%) | 1316.9 s | 182 | 6,812,816 | 42,590 | **10,069** | $7.01 |

### Results by task

Times are in seconds. `F` means the run finished but failed grading. Bold marks the fastest passing run.

| Suite | Task | Bash | Starlark | OCaml | JavaScript | Codex |
|---|---|---:|---:|---:|---:|---:|
| SWE-bench Verified | Flask #5014 | 34.1 | **33.5** | 40.3 | 36.4 | 40.2 |
| SWE-bench Verified | Sphinx #9281 | 52.0 | 82.2 | 79.8 | **50.9** | 61.0 |
| SWE-bench Verified | scikit-learn #14629 | 69.3 | **65.2** | 66.9 | 88.1 | 88.5 |
| SWE-bench Verified | Astropy #14096 | **41.4** | 73.3 | 44.0 | 52.2 | 76.7 |
| SWE-bench Verified | Matplotlib #22871 | 43.3 | 43.1 | **37.4** | 39.1 | 46.9 |
| SWE-bench Verified | Requests #6028 | 279.5 F | 99.9 F | **55.6** | 52.2 F | 153.8 F |
| SWE-bench Verified | SymPy #14248 | 326.9 F | 323.2 F | 277.2 F | 313.9 F | 225.7 F |
| SWE-bench Verified | Pylint #4551 | 332.6 F | 317.1 F | 227.2 F | 370.3 F | 371.1 F |
| SWE-Gen Rust | nom #747 | 42.1 | 41.0 | 45.5 | **38.4** | 52.0 |
| SWE-Gen Rust | Rayon #304 | **237.6** | 241.4 | 243.4 | 247.9 | 281.2 |
| SWE-Gen Rust | thiserror #399 | 198.4 | 182.8 | 152.8 | **151.2** | 169.5 |
| SWE-Gen Rust | rustls #2274 | 242.0 F | 264.7 F | 210.1 F | 223.0 F | 437.2 F |
| SWE-Gen Rust | mdBook #2553 | 205.2 | **177.8** | 231.7 | 213.0 | 201.4 |
| SWE-Gen Rust | Cargo #16585 | 397.9 | 377.0 | 426.4 | 398.9 | **299.5** |
| SWE-Gen Rust | Tauri #13661 | Timeout | Timeout | **538.0** | Timeout | Timeout |
| SWE-Gen Rust | Tree-sitter #5276 | Refused | **286.9** | 329.2 | Refused | Refused |

### Grading notes

- **Requests:** All five patches passed both target tests. Four failed an unrelated check against a stale temporary copy of a test file. We reproduced the failure with the official test patch alone and kept the recorded scores. Excluding Requests, all configurations passed 10 of 13 matched tasks.
- **Rayon:** The original verifier passed both the reference and an unchanged checkout. We corrected two Cargo paths in the verifier and confirmed that only the reference passed before scoring the agents.
- **Tauri:** The verifier checked only for two method names. Even the timed-out checkouts passed that check.
- **Common failures:** All five configurations missed the expected matrix rendering in SymPy, the `get_annotation` helper in Pylint and one certificate negotiation assertion in rustls.

## PeerBench

Three scenarios had interrupted Codex runs in earlier pilots. We reran all five configurations with an $8 stop threshold per agent. [All 15 groups](../evals/results/peerbench-code-modes.csv) finished, for 40 agent runs. Each group had a fresh checkout, six CPUs and 12 GiB of memory.

Freehands used `511d80c` with the headless install changes from `162786f`. Its ACP sessions shared peer discovery but not interpreters. Codex processes shared only the checkout. The [PeerBench harness](../evals/peerbench/README.md) graded the final tree for each group.

All configurations passed the same checks. On Chi, each produced one comma-separated `Allow` header instead of the two separate values the grader expected. Scenario time ends when the last agent finishes. Calls, tokens and costs sum all participants.

| Scenario | Agents | Checks passed | Bash | Starlark | OCaml | JavaScript | Codex |
|---|---:|---:|---:|---:|---:|---:|---:|
| CooperBench: Chi #56 methods | 2 | 1/2 | 484.15 s | 545.29 s | 514.06 s | **359.02 s** | 406.51 s |
| Solari surface | 3 | 4/4 | 433.95 s | 379.78 s | **375.43 s** | 455.55 s | 390.89 s |
| Reqwest middleware | 3 | 4/4 | 313.65 s | **296.26 s** | 302.74 s | 349.96 s | 329.31 s |

| Code mode | Checks passed | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 9/10 (90%) | 1231.75 s | 257 | 8,362,370 | 101,330 | 34,780 | $11.15 |
| Starlark | 9/10 (90%) | 1221.33 s | 251 | 7,641,425 | 98,658 | 36,560 | $10.52 |
| OCaml | 9/10 (90%) | 1192.23 s | **207** | **6,849,330** | 96,413 | 31,212 | **$10.14** |
| JavaScript | 9/10 (90%) | 1164.53 s | 224 | 7,448,741 | 93,038 | 33,155 | $10.33 |
| Codex | 9/10 (90%) | **1126.71 s** | 310 | 13,694,218 | **90,728** | **29,078** | $12.75 |

### OCaml relative to Codex

This comparison uses OCaml, the default Freehands mode, for every scenario. The second row excludes Chi, the only scenario with a failed check. Percentages compare unrounded totals with Codex. Negative values mean less time, fewer tokens or lower cost.

| Scenarios | Freehands | Codex | Wall time | Input tokens | Estimated cost |
|---|---:|---:|---:|---:|---:|
| All 3 | 1192.23 s | 1126.71 s | +5.8% | -50.0% | -20.5% |
| 2 fully solved | 678.17 s | 720.20 s | -5.8% | -49.7% | -23.5% |

This compares clients, not the effect of enabling peering. For that question see the [same-build peered vs unpeered pilot](peering.md#peering-benchmark).
