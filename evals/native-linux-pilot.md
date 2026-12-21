# Native Linux pilot: Freehands SELF vs Codex

December 16, 2026 · [52 retained trials](native-linux-pilot.csv) · [Frozen draw](selection.json) · [Extension](extension.json) · [Infrastructure checks](pilot-extended-controls.json)

This report covers the original medium-effort run. For the later high-effort comparison, see [paired deltas](README.md#reproduce-the-measured-deltas-offline).

**Codex scored higher on one task. The other 25 scores matched exactly.** Freehands cost less on 21 tasks, but saved only $0.15 in aggregate and took 19.8% longer in summed agent execution. These are exploratory results for this task mix, not evidence of equivalent accuracy or a general cost advantage.

| Suite | Tasks | Freehands score | Codex score | Freehands USD | Codex USD | Freehands s/task | Codex s/task |
|---|---:|---:|---:|---:|---:|---:|---:|
| Terminal-Bench | 6 | 3/6 | 4/6 | 9.38 | 6.81 | 222.2 | 167.8 |
| SWE-bench Verified | 9 | 8/9 | 8/9 | 0.97 | 2.07 | 24.2 | 31.7 |
| SWE-Gen Rust | 7 | 3/7 | 3/7 | 3.93 | 5.10 | 125.3 | 103.7 |
| FeatureBench Lite | 2 | 1/2 | 1/2 | 1.24 | 1.50 | 119.2 | 100.3 |
| SlopCodeBench | 2 | 71.37% | 71.37% | 4.44 | 4.62 | 460.4 | 387.9 |
| **All, one vote per task** | **26** | **63.18%** | **67.03%** | **19.95** | **20.10** | **138.0** | **115.1** |

For the 24 binary tasks Freehands passed 15 and Codex 16. Both failed eight. Only `mvcc-lsm-compaction` differed (Freehands failed four verifier tests, Codex passed). For SlopCodeBench we used the reported per-task `strict_pass_rate` (97.15% and 45.59% for both), not a binary threshold. Equal weighting of the five suite means instead gives 60.62% vs 63.96%. Neither aggregate is the paper's score.

## Resource use

| Retained-trial metric | Freehands SELF | Codex |
|---|---:|---:|
| Mean estimated cost | $0.7673 | $0.7731 |
| Median estimated cost | $0.3271 | $0.5826 |
| Normalized cost at legacy rates | $27.63 | $29.21 |
| Model calls | 459 | 512 |
| Input tokens including cache | 10,490,840 | 13,717,377 |
| Cached input share | 90.67% | 93.24% |
| Input tokens not served from cache | 978,623 | 927,786 |
| Output tokens | 166,724 | 142,859 |
| Median execution time | 76.1 s | 73.4 s |

Freehands used 23.5% fewer input tokens, but more noncached input and 16.7% more output. On `vba-userform-port` and `sglang-qwen-burst`, both failed and Freehands spent $7.21 vs $4.19. Those two trials offset $3.02 of its $3.17 savings on the other 24. They remain in the headline results. Only one Freehands task recorded transcript edits (three on `vba-userform-port`); this run does not isolate a memory-editing benefit.

## Accounting and limits

- One attempt per retained agent-task, GPT-6.3-astra medium, Codex 0.178.0 vs Freehands self. Serial agent runs, same task checksums. Agent execution excludes setup and verification, and sums checkpoint execution for multistep tasks. No inference cost for the oracle/no-op controls.
- Of 30 planned tasks, two Rust and two FeatureBench slots went unfilled because too few candidates in their fixed pools passed both controls. A task requiring unsupported MCP was excluded before inference for either agent. No replacements based on model scores.
- Initial attempts affected by a missing Codex helper ($0.1536792) and a Freehands adapter NUL crash ($0.4259496) were archived and repeated after fixes. Including those costs, estimated spend was **$40.63**, not an invoice. Retained usage totals reconcile with Harbor. The meter used $8/$0.40/$10/$40 per million ordinary input/cache read/cache write/output tokens. No metered request exceeded 272k input tokens. Legacy normalization uses $10/$1/$50 without a separate write rate.
- Small, heterogeneous sample; only one discordant binary pair. A descriptive paired bootstrap (20,000 resamples of the 26 task pairs with replacement, Python `Random(42)`, percentile endpoints) puts the Freehands-minus-Codex mean cost difference at −$0.006/task (95% interval −$0.154 to +$0.219) and execution difference at +22.9 s (+4.5 to +45.7). This does not model repeated-run variation or selection effects.

To regenerate the CSV, set `RUN` to the private run directory and use `python3.12 evals/export_pilot.py "$RUN" > evals/native-linux-pilot.csv`. Do not publish the raw trial folders.

## Freehands context audit

[Reproduction guide: t6, t7 and t1, including the loopback threshold test](compaction-repro.md)

[Request-level CSV](native-linux-context.csv) · `python3.12 evals/audit_context.py "$RUN/jobs" > evals/native-linux-context.csv`. Local event counts, policy flags, edit counts and final history checks repeat per session, not per request. `delta` compares successive requests within one checkpoint only.

Across 26 retained Freehands tasks (33 sessions including separate checkpoints), the event logs contain 459 model responses and 426 tool calls. No local compaction starts, completions, failures, API errors or server compactions were recorded. Input usage never decreased within any session. Every command and tool output in the final histories matched the journal in order. Threshold compaction was disabled; the benchmark did not supply a known context window for this model. No overflow triggered recovery. This is not evidence of a failed summarizer.

The only three transcript edits happened on `t6`. Tool calls 7, 17 and 24 invoked a helper which appended three screenshots each to the original user message, not a summary. The following requests (8, 18, 25) reported zero cached input and 130,596 cache-write tokens in total. Modifying the early prefix is consistent with that loss of cache reuse; these are not measured counterfactual savings. On `t7` input grew from 624 to 113,591 tokens without edits. Its 3,922,112 total input tokens are cumulative across 55 calls, not a single context size.
