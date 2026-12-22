# Benchmarks

Evaluations comparing Freehands code modes, [Auto](collaborative-notebooks.md#auto-mode), [peering](peering.md), Python Freehand and Codex CLI 0.178.0. Raw trial CSVs live under [evals/results/](../evals/results/).

All runs used GPT-6.3-Astra at high reasoning effort with one trial per configuration and task, so these numbers do not measure run-to-run variance.

- **Time** excludes setup and grading.
- **Input** includes cached tokens; **Output** includes reasoning tokens.
- **Cost** estimates use API pricing in USD, not subscription charges. **Bold** marks the best result per column when results differ.

## Single-agent tasks

[112 trials](../evals/results/harbor-code-modes.csv) run with [Harbor](../evals/README.md) 0.28 across eight SWE-bench Verified tasks and eight SWE-Gen Rust tasks (4 CPUs per container, SELF mode without peering). C++ and Auto ran on later builds than the initial four modes and Codex.

### Outcomes (all 16 tasks)

Timeouts and provider refusals count against pass rate, not grading failures.

| Code mode | Pass rate | Failed grading | Timeouts | Refusals |
|---|---:|---:|---:|---:|
| Bash | 10/16 (62.5%) | 4 | 1 | 1 |
| Starlark | 11/16 (68.75%) | 4 | 1 | 0 |
| OCaml | **13/16 (81.25%)** | 3 | 0 | 0 |
| JavaScript | 10/16 (62.5%) | 4 | 1 | 1 |
| C++ | 10/16 (62.5%) | 4 | 1 | 1 |
| Auto | 11/16 (68.75%) | 4 | 1 | 0 |
| Codex | 10/16 (62.5%) | 4 | 1 | 1 |

### Resource use (14 shared completions)

Excludes Tauri and Tree-sitter, where incomplete attempts lack full usage data. OCaml's extra pass here reflects a [Requests grading issue](#grading-notes).

| Code mode | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 10/14 (71.4%) | 2502.3 s | 221 | **5,776,255** | 73,604 | 22,932 | $9.39 |
| Starlark | 10/14 (71.4%) | 2321.9 s | 286 | 7,935,570 | 76,834 | 21,751 | $9.67 |
| OCaml | **11/14 (78.6%)** | **2138.6 s** | **211** | 6,138,903 | **71,773** | **19,342** | $8.93 |
| JavaScript | 10/14 (71.4%) | 2275.6 s | 239 | 7,291,698 | 76,842 | 25,054 | $9.72 |
| C++ | 10/14 (71.4%) | 2385.9 s | 252 | 6,528,627 | 77,012 | 23,109 | $8.78 |
| Auto | 10/14 (71.4%) | 2259.7 s | 226 | 6,106,964 | 75,828 | 26,017 | **$8.66** |
| Codex | 10/14 (71.4%) | 2504.8 s | 339 | 14,219,620 | 82,496 | 19,791 | $13.29 |

<details>
<summary>Per-task timings and 10-task all-pass totals</summary>

Times are in seconds; `F` marks a grading failure.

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

Totals across the 10 tasks passed by every configuration:

| Code mode | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|
| Bash | 1321.3 s | **130** | **3,040,057** | **39,303** | 10,130 | $5.31 |
| Starlark | 1317.1 s | 168 | 4,145,844 | 42,239 | 10,640 | $5.38 |
| OCaml | 1368.4 s | 139 | 4,041,285 | 43,619 | 10,154 | $5.65 |
| JavaScript | 1316.2 s | 149 | 4,283,352 | 42,372 | 10,850 | $5.64 |
| C++ | 1399.5 s | 156 | 3,831,035 | 43,436 | 11,699 | $5.19 |
| Auto | **1312.1 s** | 147 | 3,651,940 | 41,957 | 12,660 | **$5.03** |
| Codex | 1316.9 s | 182 | 6,812,816 | 42,590 | **10,069** | $7.01 |

</details>

### Grading notes

- **Requests #6028:** all seven patches passed both target tests; six failed an unrelated check against a stale temp file (reproducible with the upstream test patch alone). Excluding Requests, all configurations passed 10/13 matched tasks.
- **Rayon #304:** the upstream verifier passed an unchanged checkout; two Cargo paths were corrected before scoring.
- **SymPy / Pylint / rustls:** all seven configurations missed the same grading assertions.

## DABstep

Pilot of three easy and six hard questions from [Adyen's DABstep](https://huggingface.co/datasets/adyen/DABstep) ([36 trials](../evals/results/dabstep.csv), run via [Harbor](../evals/README.md#dabstep-with-sql)). Prompts for SQL and Auto were tuned during this pilot, so it is not a held-out score on the full 450-question split. Auto chose SQL on 43 of 49 tool calls.

| Agent | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Codex CLI 0.178.0 | 8/9 (88.9%) | 306.5 s | 53 | 761,628 | 7,904 | **104** | $1.27 |
| Freehand (Python) 0.1.6 | 8/9 (88.9%) | 265.3 s | 53 | **217,414** | 6,690 | 236 | **$0.95** |
| Freehands SQL | 8/9 (88.9%) | 250.0 s | **46** | 236,683 | **5,428** | 361 | $0.97 |
| Freehands Auto | 8/9 (88.9%) | **224.1 s** | 58 | 370,188 | 5,660 | 312 | $0.98 |

All four missed question 1472 on the same edge case (empty lists vs nulls in the supplied manual).

## Peering on vs off

Two agents implemented separate features in one shared checkout across five [CooperBench pairs](../evals/peerbench/README.md#cooperbench-pairs) ([30 groups](../evals/results/peering.csv)). With peering off, agents still saw each other's files on disk but shared no plans or reservations. OCaml ran over ACP; C++ and Auto ran later via synchronized `exec`. Compare within each pair, as request reuse (`previous_response_id`) also differed between peered and unpeered runs.

| Code mode | Peering | Checks passed | Total time | Calls | Input tokens | Reasoning tokens | Est. cost |
|---|---|---:|---:|---:|---:|---:|---:|
| OCaml | Off | 9/10 | 857.58 s | 132 | 3,131,284 | 27,560 | $6.86 |
| OCaml | On | 9/10 | **671.05 s** | **112** | **2,217,490** | **20,802** | **$5.63** |
| C++ | Off | 9/10 | **1262.53 s** | 153 | **2,959,829** | 28,636 | **$5.70** |
| C++ | On | 9/10 | 1359.18 s | **146** | 3,279,255 | **20,904** | $5.80 |
| Auto | Off | 9/10 | 1537.31 s | **130** | **2,573,815** | 27,990 | **$5.48** |
| Auto | On | 9/10 | **1091.15 s** | 141 | 2,993,128 | **20,645** | $5.78 |

<details>
<summary>Per-scenario peering on/off timings and costs</summary>

| Mode | Scenario | Checks | Unpeered time | Peered time | Unpeered cost | Peered cost |
|---|---|---:|---:|---:|---:|---:|
| OCaml | Jinja 1465 – groupby | 2/2 | 53.61 s | 52.01 s | $0.44 | $0.44 |
| OCaml | Chi 27 – patterns | 2/2 | 74.38 s | 64.38 s | $0.62 | $0.58 |
| OCaml | Jinja 1559 – translation | 2/2 | 180.14 s | 163.89 s | $1.15 | $1.03 |
| OCaml | Click 2800 – cleanup | 2/2 | 181.22 s | 87.53 s | $1.33 | $0.81 |
| OCaml | Chi 56 – methods | 1/2 | 368.23 s | 303.24 s | $3.33 | $2.77 |
| C++ | Jinja 1465 – groupby | 2/2 | 91.73 s | 84.46 s | $0.36 | $0.36 |
| C++ | Chi 27 – patterns | 2/2 | 137.12 s | 121.25 s | $0.61 | $0.49 |
| C++ | Jinja 1559 – translation | 2/2 | 375.43 s | 317.18 s | $1.22 | $1.11 |
| C++ | Click 2800 – cleanup | 2/2 | 168.06 s | 246.37 s | $0.77 | $0.94 |
| C++ | Chi 56 – methods | 1/2 | 490.19 s | 589.92 s | $2.74 | $2.90 |
| Auto | Jinja 1465 – groupby | 2/2 | 95.48 s | 96.24 s | $0.41 | $0.42 |
| Auto | Chi 27 – patterns | 2/2 | 106.87 s | 104.29 s | $0.54 | $0.69 |
| Auto | Jinja 1559 – translation | 2/2 | 369.20 s | 307.00 s | $1.45 | $1.23 |
| Auto | Click 2800 – cleanup | 2/2 | 266.18 s | 132.43 s | $1.15 | $0.73 |
| Auto | Chi 56 – methods | 1/2 | 699.58 s | 451.19 s | $1.93 | $2.71 |

</details>

## PeerBench

Three multi-agent scenarios (2–3 agents per shared checkout, 6 CPUs / 12 GiB RAM, $8 per-agent stop threshold; [21 groups / 56 agent runs](../evals/results/peerbench-code-modes.csv), run via [PeerBench](../evals/peerbench/README.md)). Freehands sessions used peering; Codex sessions shared only the checkout. Every configuration solved Solari (4/4) and Reqwest (4/4) and missed the same `Allow`-header assertion on Chi (1/2).

| Code mode | Checks passed | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 9/10 (90%) | 1231.75 s | 257 | 8,362,370 | 101,330 | 34,780 | $11.15 |
| Starlark | 9/10 (90%) | 1221.33 s | 251 | 7,641,425 | 98,658 | 36,560 | $10.52 |
| OCaml | 9/10 (90%) | 1192.23 s | **207** | **6,849,330** | 96,413 | 31,212 | **$10.14** |
| JavaScript | 9/10 (90%) | 1164.53 s | 224 | 7,448,741 | 93,038 | 33,155 | $10.33 |
| C++ | 9/10 (90%) | 1565.15 s | 304 | 10,611,138 | 99,871 | **25,820** | $12.06 |
| Auto | 9/10 (90%) | 1233.81 s | 233 | 7,865,924 | 92,841 | 26,651 | $10.53 |
| Codex | 9/10 (90%) | **1126.71 s** | 310 | 13,694,218 | **90,728** | 29,078 | $12.75 |

<details>
<summary>Per-scenario timings</summary>

| Scenario | Agents | Checks | Bash | Starlark | OCaml | JavaScript | C++ | Auto | Codex |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| CooperBench: Chi #56 methods | 2 | 1/2 | 484.15 s | 545.29 s | 514.06 s | **359.02 s** | 589.92 s | 451.19 s | 406.51 s |
| Solari surface | 3 | 4/4 | 433.95 s | 379.78 s | **375.43 s** | 455.55 s | 452.05 s | 417.78 s | 390.89 s |
| Reqwest middleware | 3 | 4/4 | 313.65 s | **296.26 s** | 302.74 s | 349.96 s | 523.18 s | 364.84 s | 329.31 s |

</details>
