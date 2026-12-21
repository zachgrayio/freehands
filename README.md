# Freehands

Freehands is a coding agent written in Rust for the terminal, desktop and [ACP editors](docs/acp.md). It builds on two ideas from Microsoft's [Freehand paper](https://arxiv.org/abs/2612.02442): give the model a programming tool and let it manage its own context.

[Install](docs/getting-started.md) with `cargo xtask install`, then run `freehands login` and `freehands` or `freehands --gui`. **Tools run as your user without a sandbox or confirmation.**

## Pluggable code modes

The agent writes code to search, edit and test. Open **Code** (`/code`) and run the next cell yourself. Here the agent finds two slow routes. You reuse its `slow` binding to check how far `/export` exceeded the budget: 310 ms.

You and the agent share a live REPL in [OCaml](docs/images/ocaml.png) (default), JavaScript or [Starlark](docs/images/starlark.png). [Bash](docs/images/bash.png) shows command history and starts a fresh shell per call. All four use the same [plugin protocol](docs/code_modes.md#protocol-v1).

![Midnight theme: two agent cells followed by your calculation in the JavaScript REPL](docs/images/code.png)

### Code modes vs Codex

Across 14 tasks that all five configurations finished, **each Freehands mode used fewer model calls and cost less than Codex**. On the 10 all five solved, total time was within 4% of Codex. Here is one win per configuration, in seconds.

| Suite | Problem | Finding | Bash | Starlark | OCaml | JS | Codex |
|---|---|---|---:|---:|---:|---:|---:|
| SWE-bench Verified | Astropy: SkyCoord errors | Bash fastest | 41 | 73 | 44 | 52 | 77 |
| SWE-bench Verified | Matplotlib: missing year | OCaml fastest | 43 | 43 | 37 | 39 | 47 |
| SWE-Gen Rust | nom: parse errors | JS fastest | 42 | 41 | 46 | 38 | 52 |
| SWE-Gen Rust | mdBook: lazy search | Starlark fastest | 205 | 178 | 232 | 213 | 201 |
| SWE-Gen Rust | Cargo: unused fields | Codex fastest | 398 | 377 | 426 | 399 | 300 |
| Both | 14 completed | Total seconds | 2502 | 2322 | 2139 | 2276 | 2505 |
| Both | Same 14 | Model calls | 221 | 286 | 211 | 239 | 339 |
| Both | Same 14 | Estimated USD | 9.39 | 9.67 | 8.93 | 9.72 | 13.29 |

[All 16 problems, scores and limitations](docs/benchmarks.md). One run per configuration, GPT-6.3-Astra high, Codex CLI 0.178.0.

## Peering

Give two agents conflicting tasks in **one checkout**, without separate worktrees or a merge step. Agents can publish plans. Freehands reserves declared write paths so unrelated edits run together. If a peer changes the same file during inference, Freehands rejects the stale write so the agent can replan.

![Dracula theme: Peers shows two plans, a lock on export.js and the release of search.js](docs/images/peers.png)

### Peering on vs off

**Peered pairs finished sooner and cost less in all five PeerBench scenarios.** Both groups ran the same Freehands build in a shared checkout and passed 9 of 10 checks.

| Savings vs unpeered Freehands | All 5 scenarios | Without Click | Click alone |
|---|---:|---:|---:|
| Wall time | **21.8%** | 13.7% | 51.7% |
| Input tokens | **29.2%** | 20.9% | 66.1% |
| Reasoning tokens | **24.5%** | 15.6% | 61.6% |
| Estimated cost | **18.0%** | 12.9% | 39.2% |

One run per configuration per scenario. Click was the largest outlier. [Per-scenario results and limitations](docs/peering.md#peering-benchmark) | [Separate PeerBench comparison with Codex](docs/benchmarks.md#peerbench)

## Edit context together

In **SELF**, the default Freehand-style mode, you and the model edit the same working transcript. Ask the agent to condense a long investigation into its conclusions. Open **Context** (`/context`) to review what remains and remove a stale tool call and its output together. Your chat history stays intact.

![Paper theme: reviewing a call and its paired output before removing them from the working context](docs/images/context.png)

[Session guide](docs/getting-started.md#shared-context) | [Model settings](docs/models.md) | [Code modes](docs/code_modes.md) | [How peering works](docs/peering.md) | [Desktop](gui/README.md)
