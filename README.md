<h1 align="center">
  <img src="icons/sidebar.png" width="120" height="60" alt=""><br>
  Freehands
</h1>

<p align="center">
  A Rust coding agent for the terminal, desktop and ACP editors.<br>
  Share a REPL with your agent, edit its context and run peers in one checkout.
</p>

<p align="center">
  <a href="docs/getting-started.md">Get started</a> &nbsp; / &nbsp;
  <a href="docs/code_modes.md">Code modes</a> &nbsp; / &nbsp;
  <a href="docs/peering.md">Peering</a> &nbsp; / &nbsp;
  <a href="docs/benchmarks.md">Benchmarks</a>
</p>

Freehands builds on two ideas from Microsoft's [Freehand paper](https://arxiv.org/abs/2612.02442): give the model a programming tool and let it manage its own context.

```sh
cargo xtask install
freehands login
freehands             # Or freehands --gui
```

**Tools run as your user without a sandbox or confirmation.**

## Pluggable code modes

The agent writes code to search, edit and test. Open **Code** (`/code`) and run the next cell yourself. Here the agent finds two slow routes. You reuse its `slow` binding to check how far `/export` exceeded the budget: 310 ms.

You and the agent share a live REPL in [OCaml](docs/images/ocaml.png) (default), JavaScript or [Starlark](docs/images/starlark.png). [Bash](docs/images/bash.png) shows command history and starts a fresh shell per call. All four use the same [plugin protocol](docs/code_modes.md#protocol-v1).

![Midnight theme: two agent cells followed by your calculation in the JavaScript REPL](docs/images/code.png)

### Code modes vs Codex

Across the 10 problems all five solved, **every Freehands mode used fewer model calls and cost less than Codex**. Times are in seconds, with the lowest value in each row in bold.

| Suite | Problem | Bash | Starlark | OCaml | JS | Codex |
|---|---|---:|---:|---:|---:|---:|
| SWE-bench Verified | Flask: blueprint names | 34.1 | **33.5** | 40.3 | 36.4 | 40.2 |
| SWE-bench Verified | Sphinx: enum defaults | 52.0 | 82.2 | 79.8 | **50.9** | 61.0 |
| SWE-bench Verified | scikit-learn: predictions | 69.3 | **65.2** | 66.9 | 88.1 | 88.5 |
| SWE-bench Verified | Astropy: SkyCoord errors | **41.4** | 73.3 | 44.0 | 52.2 | 76.7 |
| SWE-bench Verified | Matplotlib: missing year | 43.3 | 43.1 | **37.4** | 39.1 | 46.9 |
| SWE-Gen Rust | nom: parse errors | 42.1 | 41.0 | 45.5 | **38.4** | 52.0 |
| SWE-Gen Rust | Rayon: iterators | **237.6** | 241.4 | 243.4 | 247.9 | 281.2 |
| SWE-Gen Rust | thiserror: macros | 198.4 | 182.8 | 152.8 | **151.2** | 169.5 |
| SWE-Gen Rust | mdBook: lazy search | 205.2 | **177.8** | 231.7 | 213.0 | 201.4 |
| SWE-Gen Rust | Cargo: unused fields | 397.9 | 377.0 | 426.4 | 398.9 | **299.5** |
|  | **Total time (s)** | 1321.3 | 1317.1 | 1368.4 | **1316.2** | 1316.9 |
|  | **Model calls** | **130** | 168 | 139 | 149 | 182 |
|  | **Estimated cost** | **$5.31** | $5.38 | $5.65 | $5.64 | $7.01 |

One run per configuration per problem. GPT-6.3-Astra high, Codex CLI 0.178.0. Totals use unrounded measurements. [All 16 problems, scores and limitations](docs/benchmarks.md)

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

[Editor setup](docs/acp.md) | [Session guide](docs/getting-started.md#shared-context) | [Model settings](docs/models.md) | [Desktop](gui/README.md)
