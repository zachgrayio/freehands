# Code modes vs Codex

These are two small pilots, not leaderboard scores. Both used GPT-6.3-Astra at high reasoning effort with ChatGPT authentication, Codex CLI 0.178.0 and one attempt per configuration per problem. Time excludes setup and grading. USD estimates use API rates, not the subscription bill. Concurrent jobs shared a host. Differences include scheduling and model variability.

## Single-agent tasks

[80 attempts](../evals/code-modes.csv) using [Harbor](../evals/README.md) 0.28, Freehands `7be4953` with SELF, and a fresh four-CPU container per attempt. No peering. Tasks ran sequentially, the five configurations in parallel. Times below are rounded seconds. A number alone means a completed pass. `F` means a completed grader failure. Timeouts and provider refusals are incomplete, not scored passes even if a partial patch passed.

| Suite | Problem | Finding | Bash | Starlark | OCaml | JS | Codex |
|---|---|---|---:|---:|---:|---:|---:|
| SWE-bench Verified | Flask #5014 | All rejected empty blueprint names | 34 | 33 | 40 | 36 | 40 |
| SWE-bench Verified | Sphinx #9281 | JS fastest on enum rendering | 52 | 82 | 80 | 51 | 61 |
| SWE-bench Verified | scikit-learn #14629 | All passed multi-output prediction | 69 | 65 | 67 | 88 | 88 |
| SWE-bench Verified | Astropy #14096 | Bash fastest on SkyCoord errors | 41 | 73 | 44 | 52 | 77 |
| SWE-bench Verified | Matplotlib #22871 | OCaml fastest on missing year | 43 | 43 | 37 | 39 | 47 |
| SWE-bench Verified | Requests #6028 | All passed target tests; stale fixture | 279 F | 100 F | 56 | 52 F | 154 F |
| SWE-bench Verified | SymPy #14248 | All missed matrix rendering | 327 F | 323 F | 277 F | 314 F | 226 F |
| SWE-bench Verified | Pylint #4551 | All missed `get_annotation` | 333 F | 317 F | 227 F | 370 F | 371 F |
| SWE-Gen Rust | nom #747 | JS fastest on parse errors | 42 | 41 | 46 | 38 | 52 |
| SWE-Gen Rust | Rayon #304 | All passed corrected verifier | 238 | 241 | 243 | 248 | 281 |
| SWE-Gen Rust | thiserror #399 | All passed macro expansion | 198 | 183 | 153 | 151 | 169 |
| SWE-Gen Rust | rustls #2274 | All missed one negotiation test | 242 F | 265 F | 210 F | 223 F | 437 F |
| SWE-Gen Rust | mdBook #2553 | Starlark fastest on lazy search | 205 | 178 | 232 | 213 | 201 |
| SWE-Gen Rust | Cargo #16585 | Codex fastest on unused fields | 398 | 377 | 426 | 399 | 300 |
| SWE-Gen Rust | Tauri #13661 | Only OCaml finished within 600 s | timeout | timeout | 538 | timeout | timeout |
| SWE-Gen Rust | Tree-sitter #5276 | Two completions, both passed | refusal | 287 | 329 | refusal | refusal |

| Population | Metric | Bash | Starlark | OCaml | JS | Codex |
|---|---|---:|---:|---:|---:|---:|
| All 16 | Completed passes | 10 | 11 | 13 | 10 | 10 |
| 14 all finished | Passes | 10 | 10 | 11 | 10 | 10 |
| 14 all finished | Seconds | 2502 | 2322 | 2139 | 2276 | 2505 |
| 14 all finished | Model calls | 221 | 286 | 211 | 239 | 339 |
| 14 all finished | Input tokens, millions | 5.78 | 7.94 | 6.14 | 7.29 | 14.22 |
| 14 all finished | Output tokens | 73604 | 76834 | 71773 | 76842 | 82496 |
| 14 all finished | Estimated USD | 9.39 | 9.67 | 8.93 | 9.72 | 13.29 |
| 10 all passed | Seconds | 1321 | 1317 | 1368 | 1316 | 1317 |
| 10 all passed | Estimated USD | 5.31 | 5.38 | 5.65 | 5.64 | 7.01 |

Totals use unrounded times. The 14-task comparison excludes Tauri and Tree-sitter, not the grader failures. Interrupted attempts have partial usage. Input includes cached tokens; output includes reasoning.

- **Requests:** Four patches failed an unrelated check against a stale temporary copy of a test file. Reproduced with the official test patch alone. Scores stand; without this problem every configuration passed 10 of 13 matched tasks.
- **Rayon:** Stock reference and no-op both passed. Corrected two Cargo paths in the verifier only and confirmed reference pass and no-op failure before scoring.
- **Tauri:** The verifier only checked for two method names. Even the timed-out checkouts passed that check.

## PeerBench

[15 groups](../evals/peerbench/code-modes.csv), 40 agents, no interruptions. These three scenarios had interrupted Codex runs in earlier pilots. We reran every configuration with an $8 per-ticket threshold. Freehands used `511d80c` with the headless install changes from `162786f`. Each group used one fresh checkout, six CPUs and 12 GiB. Freehands ACP sessions shared peer discovery but not interpreters. Codex processes shared files only. The [harness](../evals/peerbench/README.md) graded each group's final tree.

| Suite | Problem | Finding | Bash | Starlark | OCaml | JS | Codex |
|---|---|---|---:|---:|---:|---:|---:|
| CooperBench | Chi #56 methods | All 1/2 | 484 | 545 | 514 | 359 | 407 |
| PeerBench | Solari surface | All 4/4 | 434 | 380 | 375 | 456 | 391 |
| PeerBench | Reqwest middleware | All 4/4 | 314 | 296 | 303 | 350 | 329 |
| Both | Total seconds | All 9/10 | 1232 | 1221 | 1192 | 1165 | 1127 |
| Both | Model calls | Group totals | 257 | 251 | 207 | 224 | 310 |
| Both | Estimated USD | Group totals | 11.15 | 10.52 | 10.14 | 10.33 | 12.75 |

Wall time runs until the last handoff, not the sum of agent times. Calls and cost sum all participants. Every group missed the same Chi check: one comma-separated `Allow` header instead of two separate values. The two three-agent Rust scenarios passed outright.

The default mode (OCaml) stayed fixed across scenarios. Changes are relative to Codex, using unrounded totals. Negative means less time, fewer tokens or lower cost.

| Scenarios | Freehands | Codex | Wall time | Input tokens | Estimated cost |
|---|---:|---:|---:|---:|---:|
| All 3 | 1192.23 s | 1126.71 s | +5.8% | -50.0% | -20.5% |
| 2 fully solved | 678.17 s | 720.20 s | -5.8% | -49.7% | -23.5% |

This compares clients, not the effect of enabling peering. For that question see the [same-build peered vs unpeered pilot](peering.md#peering-benchmark).
