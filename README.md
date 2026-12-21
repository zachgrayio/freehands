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

**OCaml finished all 16 tasks and passed 13.** Rates use all 16 attempts, with timeouts and refusals listed separately from failed grades.

| All 16 tasks | Bash | Starlark | OCaml | JS | Codex |
|---|---:|---:|---:|---:|---:|
| Passed | 10 (62.50%) | 11 (68.75%) | **13 (81.25%)** | 10 (62.50%) | 10 (62.50%) |
| Failed grading | 4 (25.00%) | 4 (25.00%) | **3 (18.75%)** | 4 (25.00%) | 4 (25.00%) |
| Timed out | 1 | 1 | **0** | 1 | 1 |
| Provider refused | 1 | **0** | **0** | 1 | 1 |

On the 14 tasks all five finished, **OCaml used 38% fewer model calls and cost 33% less than Codex**. A stale test file accounts for the one-pass difference.

| 14 tasks all finished | Bash | Starlark | OCaml | JS | Codex |
|---|---:|---:|---:|---:|---:|
| Passed | 10/14 | 10/14 | **11/14** | 10/14 | 10/14 |
| Model calls | 221 | 286 | **211** | 239 | 339 |
| Input tokens | **5.78M** | 7.94M | 6.14M | 7.29M | 14.22M |
| Total time (s) | 2502.3 | 2321.9 | **2138.6** | 2275.6 | 2504.8 |
| Estimated cost | $9.39 | $9.67 | **$8.93** | $9.72 | $13.29 |

<details>
<summary>All 16 problems: times, failures and interruptions</summary>

Numbers are seconds. **Bold** marks the fastest passing run. `F` marks a failed grade. The last two problems had interruptions and are excluded from the 14-task totals.

| Suite | Problem | Bash | Starlark | OCaml | JS | Codex |
|---|---|---:|---:|---:|---:|---:|
| SWE-bench Verified | Flask: blueprint names | 34.1 | **33.5** | 40.3 | 36.4 | 40.2 |
| SWE-bench Verified | Sphinx: enum defaults | 52.0 | 82.2 | 79.8 | **50.9** | 61.0 |
| SWE-bench Verified | scikit-learn: predictions | 69.3 | **65.2** | 66.9 | 88.1 | 88.5 |
| SWE-bench Verified | Astropy: SkyCoord errors | **41.4** | 73.3 | 44.0 | 52.2 | 76.7 |
| SWE-bench Verified | Matplotlib: missing year | 43.3 | 43.1 | **37.4** | 39.1 | 46.9 |
| SWE-bench Verified | Requests: proxy auth | 279.5 F | 99.9 F | **55.6** | 52.2 F | 153.8 F |
| SWE-bench Verified | SymPy: matrix printing | 326.9 F | 323.2 F | 277.2 F | 313.9 F | 225.7 F |
| SWE-bench Verified | Pylint: type hints | 332.6 F | 317.1 F | 227.2 F | 370.3 F | 371.1 F |
| SWE-Gen Rust | nom: parse errors | 42.1 | 41.0 | 45.5 | **38.4** | 52.0 |
| SWE-Gen Rust | Rayon: iterators | **237.6** | 241.4 | 243.4 | 247.9 | 281.2 |
| SWE-Gen Rust | thiserror: macros | 198.4 | 182.8 | 152.8 | **151.2** | 169.5 |
| SWE-Gen Rust | rustls: negotiation | 242.0 F | 264.7 F | 210.1 F | 223.0 F | 437.2 F |
| SWE-Gen Rust | mdBook: lazy search | 205.2 | **177.8** | 231.7 | 213.0 | 201.4 |
| SWE-Gen Rust | Cargo: unused fields | 397.9 | 377.0 | 426.4 | 398.9 | **299.5** |
| SWE-Gen Rust | Tauri: cookies | Timeout | Timeout | **538.0** | Timeout | Timeout |
| SWE-Gen Rust | Tree-sitter: WASM realloc | Refused | **286.9** | 329.2 | Refused | Refused |

On the **10 tasks all five passed**, every Freehands mode used fewer calls and cost less than Codex.

| 10 tasks all passed | Bash | Starlark | OCaml | JS | Codex |
|---|---:|---:|---:|---:|---:|
| Total time (s) | 1321.3 | 1317.1 | 1368.4 | **1316.2** | 1316.9 |
| Model calls | **130** | 168 | 139 | 149 | 182 |
| Estimated cost | **$5.31** | $5.38 | $5.65 | $5.64 | $7.01 |

</details>

One run per configuration per problem with GPT-6.3-Astra high and Codex CLI 0.178.0. [Grading notes and measurements](docs/benchmarks.md)

## Peering

Give two agents conflicting tasks in **one checkout**, without separate worktrees or a merge step. Agents can publish plans. Freehands reserves declared write paths so unrelated edits run together. If a peer changes the same file during inference, Freehands rejects the stale write so the agent can replan.

![Dracula theme: Peers shows two plans, a lock on export.js and the release of search.js](docs/images/peers.png)

### Peering on vs off

**Peered pairs finished sooner and cost less in all five PeerBench scenarios.** Each pair shared one checkout and used the same Freehands build.

| Metric | Unpeered | Peered | Savings |
|---|---:|---:|---:|
| Checks passed | 9/10 (90%) | 9/10 (90%) | - |
| Checks failed | 1/10 (10%) | 1/10 (10%) | - |
| Wall time | 857.58 s | **671.05 s** | 21.8% |
| Input tokens | 3,131,284 | **2,217,490** | 29.2% |
| Reasoning tokens | 27,560 | **20,802** | 24.5% |
| Estimated cost | $6.86 | **$5.63** | 18.0% |

One run per configuration per scenario. [Per-scenario results and limitations](docs/peering.md#peering-benchmark) | [Separate PeerBench comparison with Codex](docs/benchmarks.md#peerbench)

## Edit context together

In **SELF**, the default Freehand-style mode, you and the model edit the same working transcript. Ask the agent to condense a long investigation into its conclusions. Open **Context** (`/context`) to review what remains and remove a stale tool call and its output together. Your chat history stays intact.

![Paper theme: reviewing a call and its paired output before removing them from the working context](docs/images/context.png)

[Editor setup](docs/acp.md) | [Session guide](docs/getting-started.md#shared-context) | [Model settings](docs/models.md) | [Desktop](gui/README.md)
