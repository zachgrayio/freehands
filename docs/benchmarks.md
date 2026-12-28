# Benchmarks

Evaluations comparing Freehands code modes, [Auto](code-modes.md#auto-mode), [peering](peering.md), Python Freehand and Codex CLI 0.178.0. Raw trial CSVs live under [evals/results/](../evals/results/).

[Blood](../code_modes/blood/README.md) is bundled. [Freehands Python](../code_modes/optional/python/README.md) is an optional worker, distinct from Microsoft’s Python Freehand. Both have [single-agent](#single-agent-tasks) and [DABstep](#dabstep) results. The two multi-agent datasets include Blood but not Python. For measurements without a model, see [v0.2.0 worker latency and throughput](code-mode-protocol.md#protocol-benchmarks).

All runs used GPT-6.3-Astra at high reasoning effort with one trial per configuration and task, so these numbers do not measure run-to-run variance.

- **Time** excludes setup and grading.
- **Input** includes cached tokens; **Output** includes reasoning tokens.
- **Cost** estimates use API pricing in USD, not subscription charges. **Bold** marks the best result per column when results differ.

## Single-agent tasks

[144 trials](../evals/results/harbor-code-modes.csv) run with [Harbor](../evals/README.md) 0.28 across eight SWE-bench Verified tasks and eight SWE-Gen Rust tasks (4 CPUs per container, SELF mode without peering). Python used the worker at `10da908` with the [offline Harbor bundle](../evals/README.md#setup). The Flask and two DABstep smoke trials count once; the remaining tasks ran in parallel batches with the same worker and model settings. Blood, Bash and Codex ran at commit `29ffa7c`; C++ and Auto (prior 6-provider set) ran on an earlier build, and Starlark, OCaml and JavaScript ran on the initial build.

### Shared completions (14 tasks)

Covers the 14 tasks completed by every configuration, excluding Tauri #13661 (600 s timeouts) and Tree-sitter #5276 (single-run provider refusals). OCaml's extra pass here reflects a [Requests grading issue](#grading-notes).

| Code mode | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 10/14 (71.4%) | 2514.9 s | 249 | 6,659,277 | 85,381 | 32,479 | $9.70 |
| Starlark | 10/14 (71.4%) | 2321.9 s | 286 | 7,935,570 | 76,834 | 21,751 | $9.67 |
| OCaml | **11/14 (78.6%)** | **2138.6 s** | **211** | 6,138,903 | 71,773 | **19,342** | $8.93 |
| JavaScript | 10/14 (71.4%) | 2275.6 s | 239 | 7,291,698 | 76,842 | 25,054 | $9.72 |
| C++ | 10/14 (71.4%) | 2385.9 s | 252 | 6,528,627 | 77,012 | 23,109 | $8.78 |
| Blood | 10/14 (71.4%) | 2355.8 s | 269 | 6,592,072 | 76,717 | 23,976 | $8.81 |
| Python | 10/14 (71.4%) | 2228.8 s | 250 | **6,090,949** | **71,368** | 24,002 | **$8.17** |
| Auto | 10/14 (71.4%) | 2259.7 s | 226 | 6,106,964 | 75,828 | 26,017 | $8.66 |
| Codex | 10/14 (71.4%) | 2716.0 s | 344 | 15,338,945 | 91,129 | 23,499 | $14.33 |

On the shared 14, Python matched Codex and Bash on passes while taking 17.9% and 11.4% less time and costing 43.0% and 15.7% less, respectively. Compared with OCaml, Python cost 8.5% less but took 4.2% longer and passed one fewer task (Requests). Percentages use unrounded trial totals.

<details>
<summary>Outcomes across all 16 tasks (including timeouts and provider refusals)</summary>

Timeouts (Tauri #13661) and provider refusals (Tree-sitter #5276) count against pass rate, not grading failures. Because each configuration ran once, differences here reflect single-run timeout/refusal variance rather than grading outcomes.

| Code mode | Pass rate | Failed grading | Timeouts | Refusals |
|---|---:|---:|---:|---:|
| Bash | 11/16 (68.75%) | 4 | 1 | 0 |
| Starlark | 11/16 (68.75%) | 4 | 1 | 0 |
| OCaml | **13/16 (81.25%)** | 3 | 0 | 0 |
| JavaScript | 10/16 (62.50%) | 4 | 1 | 1 |
| C++ | 10/16 (62.50%) | 4 | 1 | 1 |
| Blood | 10/16 (62.50%) | 4 | 1 | 1 |
| Python | 11/16 (68.75%) | 4 | 1 | 0 |
| Auto | 11/16 (68.75%) | 4 | 1 | 0 |
| Codex | 12/16 (75.00%) | 4 | 0 | 0 |

</details>

<details>
<summary>Per-task timings and 10-task all-pass totals</summary>

Times are in seconds; `F` marks a grading failure.

| Suite | Task | Bash | Starlark | OCaml | JavaScript | C++ | Blood | Python | Auto | Codex |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| SWE-bench Verified | Flask #5014 | 40.3 | 33.5 | 40.3 | 36.4 | **30.6** | 34.1 | 37.6 | 34.6 | 47.3 |
| SWE-bench Verified | Sphinx #9281 | 70.1 | 82.2 | 79.8 | 50.9 | 56.5 | **38.7** | 49.8 | 45.0 | 69.4 |
| SWE-bench Verified | scikit-learn #14629 | 78.3 | **65.2** | 66.9 | 88.1 | 70.7 | 81.6 | 95.8 | 85.8 | 73.4 |
| SWE-bench Verified | Astropy #14096 | 73.7 | 73.3 | **44.0** | 52.2 | 49.8 | 45.8 | 52.6 | 46.5 | 89.5 |
| SWE-bench Verified | Matplotlib #22871 | 54.2 | 43.1 | 37.4 | 39.1 | 39.3 | 48.5 | **35.3** | 46.8 | 47.1 |
| SWE-bench Verified | Requests #6028 | 59.6 F | 99.9 F | **55.6** | 52.2 F | 64.1 F | 62.2 F | 64.5 F | 58.2 F | 159.8 F |
| SWE-bench Verified | SymPy #14248 | 240.5 F | 323.2 F | 277.2 F | 313.9 F | 347.3 F | 278.0 F | 334.1 F | 306.4 F | 349.1 F |
| SWE-bench Verified | Pylint #4551 | 388.8 F | 317.1 F | 227.2 F | 370.3 F | 323.6 F | 303.6 F | 283.0 F | 310.5 F | 315.5 F |
| SWE-Gen Rust | nom #747 | 57.8 | 41.0 | 45.5 | 38.4 | 36.5 | 33.7 | **33.4** | 34.9 | 48.5 |
| SWE-Gen Rust | Rayon #304 | 272.1 | 241.4 | 243.4 | 247.9 | 264.2 | 284.7 | **217.4** | 248.5 | 272.3 |
| SWE-Gen Rust | thiserror #399 | 300.8 | 182.8 | 152.8 | **151.2** | 185.1 | 225.6 | 194.3 | 184.7 | 153.8 |
| SWE-Gen Rust | rustls #2274 | 302.3 F | 264.7 F | 210.1 F | 223.0 F | 251.4 F | 236.3 F | 289.1 F | 272.5 F | 519.9 F |
| SWE-Gen Rust | mdBook #2553 | 180.9 | **177.8** | 231.7 | 213.0 | 250.7 | 234.8 | 187.3 | 253.2 | 208.5 |
| SWE-Gen Rust | Cargo #16585 | 395.4 | 377.0 | 426.4 | 398.9 | 416.2 | 448.2 | 354.6 | **332.2** | 362.0 |
| SWE-Gen Rust | Tauri #13661 | Timeout | Timeout | **538.0** | Timeout | Timeout | Timeout | Timeout | Timeout | 585.2 |
| SWE-Gen Rust | Tree-sitter #5276 | 353.6 | 286.9 | 329.2 | Refusal | Refusal | Refusal | 315.8 | **213.5** | 399.3 |

Totals across the 10 tasks passed by every configuration:

| Code mode | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|
| Bash | 1523.7 s | 157 | 3,800,436 | 51,071 | 18,432 | $5.79 |
| Starlark | 1317.1 s | 168 | 4,145,844 | 42,239 | 10,640 | $5.38 |
| OCaml | 1368.4 s | **139** | 4,041,285 | 43,619 | **10,154** | $5.65 |
| JavaScript | 1316.2 s | 149 | 4,283,352 | 42,372 | 10,850 | $5.64 |
| C++ | 1399.5 s | 156 | 3,831,035 | 43,436 | 11,699 | $5.19 |
| Blood | 1475.7 s | 177 | 4,093,142 | 45,790 | 13,217 | $5.34 |
| Python | **1258.1 s** | 148 | **3,239,451** | **38,354** | 11,023 | **$4.53** |
| Auto | 1312.1 s | 147 | 3,651,940 | 41,957 | 12,660 | $5.03 |
| Codex | 1371.7 s | 196 | 7,597,882 | 44,180 | 10,201 | $7.41 |

</details>

### Grading notes

- **Requests #6028:** all nine patches passed both target tests; eight failed an unrelated check against a stale temp file (reproducible with the upstream test patch alone). Excluding Requests, all configurations passed 10/13 matched tasks.
- **Rayon #304:** the upstream verifier passed an unchanged checkout; two Cargo paths were corrected before scoring.
- **SymPy / Pylint / rustls:** all nine configurations failed grading on these tasks.
- **Python:** Tauri hit Harbor's 600 s agent deadline. Its partial checkout passed the verifier, but the trial counts as a timeout. Pylint's remote requirements lookup failed during grading. Replaying SWE-bench 4.0.3 on the saved log confirmed the failure (missing `get_annotation` during test collection) and matched the seven other Verified reports exactly.
- **Verified parser replay (`29ffa7c`):** four trials in the 16-task rerun (Flask Bash and Codex, Matplotlib Blood, Pylint Blood) lost parser reports to remote environment lookups and were scored by replaying SWE-bench 4.0.3 against the saved test logs without modifying patches (recovering 3 passes and confirming 1 failure).

## DABstep

Pilot of three easy and six hard questions from [Adyen's DABstep](https://huggingface.co/datasets/adyen/DABstep) ([72 trials](../evals/results/dabstep.csv), run via [Harbor](../evals/README.md#dabstep-with-sql)). Freehands Python used the worker at `10da908` with the [offline Harbor bundle](../evals/README.md#setup). The OCaml comparison at `162bc17` used the same host binary, model settings and question checksums as Python. Bash, Blood and Codex ran at `29ffa7c`; Freehand (Python), SQL and Auto come from the earlier run. Prompts for SQL and Auto were tuned during this pilot, so it is not a held-out score on the full 450-question split. Auto chose SQL on 43 of 49 tool calls.

| Agent | Pass rate | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Codex CLI 0.178.0 | 8/9 (88.9%) | 273.7 s | 53 | 761,659 | 7,721 | **148** | $1.43 |
| Freehand (Python) 0.1.6 | 8/9 (88.9%) | 265.3 s | 53 | **217,414** | 6,690 | 236 | $0.95 |
| Freehands SQL | 8/9 (88.9%) | 250.0 s | 46 | 236,683 | **5,428** | 361 | $0.97 |
| Freehands Bash | 8/9 (88.9%) | 254.1 s | 55 | 250,405 | 7,186 | 269 | $0.95 |
| Freehands OCaml | 8/9 (88.9%) | 229.7 s | **45** | 275,031 | 6,849 | 314 | $1.01 |
| Freehands Blood | 8/9 (88.9%) | 266.4 s | 57 | 302,802 | 7,621 | 399 | $0.91 |
| Freehands Python | 8/9 (88.9%) | **210.9 s** | 51 | 280,907 | 5,974 | 185 | **$0.90** |
| Freehands Auto | 8/9 (88.9%) | 224.1 s | 58 | 370,188 | 5,660 | 312 | $0.98 |

All eight missed question 1472 on the same edge case (empty lists vs nulls in the supplied manual). Python took 22.9% less time than Codex, 17.0% less than Bash and 8.2% less than OCaml, with estimated costs lower by 37.3%, 5.6% and 10.9%, respectively. It used more input tokens than Bash or OCaml.

Freehands Python used the preloaded Polars alias on all nine questions without an explicit import. All 42 cells executed successfully. Python used more calls and input tokens than SQL but finished 39.1 s sooner; question 1819 accounted for 30.0 s of that difference.

## Peering on vs off

Two agents implemented separate features in one shared checkout across five [CooperBench pairs](../evals/peerbench/README.md#cooperbench-pairs) ([55 groups](../evals/results/peering.csv)). With peering off, agents still saw each other's files on disk but shared no plans or reservations. OCaml ran over ACP; C++ and Auto ran later via synchronized `exec`; Bash, Blood and the unpeered Codex shared-checkout control ran at commit `29ffa7c`. Compare within each pair, as request reuse (`previous_response_id`) also differed between earlier peered and unpeered runs.

| Code mode | Peering | Checks passed | Total time | Calls | Input tokens | Reasoning tokens | Est. cost |
|---|---|---:|---:|---:|---:|---:|---:|
| OCaml | Off | 9/10 | 857.58 s | 132 | 3,131,284 | 27,560 | $6.86 |
| OCaml | On | 9/10 | **671.05 s** | **112** | **2,217,490** | **20,802** | **$5.63** |
| C++ | Off | 9/10 | **1262.53 s** | 153 | **2,959,829** | 28,636 | **$5.70** |
| C++ | On | 9/10 | 1359.18 s | **146** | 3,279,255 | **20,904** | $5.80 |
| Auto | Off | 9/10 | 1537.31 s | **130** | **2,573,815** | 27,990 | **$5.48** |
| Auto | On | 9/10 | **1091.15 s** | 141 | 2,993,128 | **20,645** | $5.78 |
| Bash | Off | **9/10** | **1123.65 s** | **148** | **2,922,896** | 27,908 | **$5.60** |
| Bash | On | 8/10 | 1162.23 s | 170 | 4,130,371 | **23,906** | $6.72 |
| Blood | Off | 9/10 | **1167.92 s** | **160** | **3,274,078** | 28,325 | **$5.79** |
| Blood | On | 9/10 | 1186.39 s | 170 | 3,609,021 | **24,236** | $6.24 |
| Codex | Shared tree only | 9/10 | 1172.83 s | 206 | 7,079,595 | 21,136 | $7.60 |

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
| Bash | Jinja 1465 – groupby | 2/2 | 85.00 s | 79.88 s | $0.38 | $0.36 |
| Bash | Chi 27 – patterns | 2/2 | 98.39 s | 104.16 s | $0.58 | $0.64 |
| Bash | Jinja 1559 – translation | 2/2 | 330.81 s | 297.02 s | $1.37 | $1.25 |
| Bash | Click 2800 – cleanup | 2/2 / 1/2 | 184.48 s | 209.62 s | $0.88 | $1.15 |
| Bash | Chi 56 – methods | 1/2 | 424.97 s | 471.55 s | $2.40 | $3.31 |
| Blood | Jinja 1465 – groupby | 2/2 | 94.32 s | 97.35 s | $0.39 | $0.47 |
| Blood | Chi 27 – patterns | 2/2 | 92.10 s | 90.11 s | $0.49 | $0.54 |
| Blood | Jinja 1559 – translation | 2/2 | 312.64 s | 289.27 s | $1.16 | $1.19 |
| Blood | Click 2800 – cleanup | 2/2 | 174.07 s | 260.43 s | $0.84 | $1.38 |
| Blood | Chi 56 – methods | 1/2 | 494.79 s | 449.23 s | $2.91 | $2.65 |

</details>

## PeerBench

Three multi-agent scenarios (2–3 agents per shared checkout, 6 CPUs / 12 GiB RAM, $8 per-agent stop threshold; [24 groups / 64 agent runs](../evals/results/peerbench-code-modes.csv), run via [PeerBench](../evals/peerbench/README.md)). Blood, Bash and Codex ran at commit `29ffa7c`; the other five modes come from earlier runs. Freehands sessions used peering; Codex sessions shared only the checkout. Every configuration solved Solari (4/4) and Reqwest (4/4) and missed the same `Allow`-header assertion on Chi (1/2).

| Code mode | Checks passed | Time | Calls | Input tokens | Output tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|---:|
| Bash | 9/10 (90%) | 1282.74 s | 236 | 8,327,002 | 99,992 | 35,136 | $11.32 |
| Starlark | 9/10 (90%) | 1221.33 s | 251 | 7,641,425 | 98,658 | 36,560 | $10.52 |
| OCaml | 9/10 (90%) | 1192.23 s | **207** | **6,849,330** | 96,413 | 31,212 | **$10.14** |
| JavaScript | 9/10 (90%) | 1164.53 s | 224 | 7,448,741 | 93,038 | 33,155 | $10.33 |
| C++ | 9/10 (90%) | 1565.15 s | 304 | 10,611,138 | 99,871 | **25,820** | $12.06 |
| Blood | 9/10 (90%) | **1149.50 s** | 254 | 8,678,872 | **89,646** | 30,732 | $10.89 |
| Auto | 9/10 (90%) | 1233.81 s | 233 | 7,865,924 | 92,841 | 26,651 | $10.53 |
| Codex | 9/10 (90%) | 1296.48 s | 316 | 15,150,486 | 98,565 | 31,342 | $13.99 |

<details>
<summary>Per-scenario timings</summary>

| Scenario | Agents | Checks | Bash | Starlark | OCaml | JavaScript | C++ | Blood | Auto | Codex |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| CooperBench: Chi #56 methods | 2 | 1/2 | 471.55 s | 545.29 s | 514.06 s | **359.02 s** | 589.92 s | 449.23 s | 451.19 s | 448.14 s |
| Solari surface | 3 | 4/4 | 511.92 s | 379.78 s | **375.43 s** | 455.55 s | 452.05 s | 376.64 s | 417.78 s | 418.23 s |
| Reqwest middleware | 3 | 4/4 | 299.27 s | **296.26 s** | 302.74 s | 349.96 s | 523.18 s | 323.63 s | 364.84 s | 430.11 s |

</details>
