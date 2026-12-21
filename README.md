<h1 align="center">
  <img src="icons/sidebar.png" width="120" height="60" alt=""><br>
  Freehands
</h1>

<p align="center">
  A coding agent for the terminal, desktop and ACP-compatible editors.
</p>

<p align="center">
  <a href="#novel-contributions">Contributions</a> &nbsp; / &nbsp;
  <a href="#shared-context">Context</a> &nbsp; / &nbsp;
  <a href="#getting-started">Get started</a> &nbsp; / &nbsp;
  <a href="#benchmarks">Benchmarks</a>
</p>

Freehands is written in Rust and builds on two ideas from Microsoft's [Freehand paper](https://arxiv.org/abs/2612.02442). The model writes programs to interact with the repository and decides what to keep in its working context.

## Novel Contributions

### Peering

Agents can work on overlapping tasks in one checkout without merging separate branches. Interactive sessions in the same directory discover each other automatically when they use the same `FREEHANDS_HOME`. Each session keeps its own conversation and interpreter.

Before editing, each agent declares which files it intends to change. Freehands reserves those paths, leaving other files available. If a second agent requests the same file, it waits for the reservation to end. If the file changed, Freehands rejects the pending edit so the agent can reread the file and revise its plan. Undeclared writes can still conflict.

The **Peers** tab (`/peers`) shows plans, reservations and recent edits. Here one agent is caching search results while another changes how exports are streamed.

![Dracula theme: Peers shows two plans, a lock on export.js and the release of search.js](docs/images/peers.png)

### Pluggable code modes

A code mode is the programming environment the agent uses to search, edit and test a project. Freehands defaults to [OCaml](docs/images/ocaml.png). To use JavaScript instead, run `freehands --tool javascript` or switch between turns with `/code javascript`.

OCaml, JavaScript and [Starlark](docs/images/starlark.png) each provide a persistent interpreter (REPL). In the **Code** tab (`/code` in the terminal), you can inspect the agent's cells and run your own when the agent is idle. [Bash](docs/images/bash.png) shows command history but starts a new shell for each call.

Here the agent stores routes that take longer than 100 ms in `slow`. In the next cell, you use `slow[1].ms - 100` to find how far `/export` exceeded that limit: 310 ms.

![Midnight theme: two agent cells followed by your calculation in the JavaScript REPL](docs/images/code.png)

### Code mode protocol

Freehands uses the same [versioned protocol](docs/code_modes.md#protocol-v1) for bundled and third-party code modes. Each provider is a separate executable. Its manifest declares capabilities such as persistent bindings and syntax checks, which the worker confirms at startup.

The host and worker exchange length-prefixed JSON over standard input and output. The worker evaluates code and writes the result to a file. Freehands manages timeouts, output previews and peer reservations, so a new provider does not need to implement those mechanisms. See the [Python example](code_modes/examples/python) and [installation guide](docs/code_modes.md#install-a-trusted-executable).

## Shared context

In the default memory mode (SELF), the model's working transcript is separate from the chat history. The model can shorten or reorganize the transcript between requests. For example, you can ask it to keep the latency budget and the two slow routes but discard the raw measurements.

Open **Context** (`/context`) to review the transcript. When the agent is idle, you can remove a tool call and its output together. This changes the next request without erasing the chat or clearing variables such as `slow` from the live interpreter.

![Paper theme: reviewing a call and its paired output before removing them from the working context](docs/images/context.png)

## Getting started

After installing the [build prerequisites](docs/getting-started.md#install), run these commands from the repository root:

```sh
cargo xtask install
freehands login
```

From your project directory, run `freehands` for the terminal or `freehands --gui` for the desktop. To connect an editor, see [Agent Client Protocol (ACP) setup](docs/acp.md).

**Tools run as your user, without a sandbox or confirmation.** Only run Freehands in environments you trust.

## Benchmarks

We used GPT-6.3-Astra at high reasoning effort for all trials. Each configuration ran once per task or scenario, so the results do not measure run-to-run variation. Times exclude setup and grading. Costs are estimates based on API pricing, not subscription charges.

### Code modes vs Codex

We tested each mode and Codex CLI 0.178.0 on eight SWE-bench Verified tasks and eight SWE-Gen Rust tasks. The table distinguishes outcomes from resource use:

- **Pass and failure rates** use all 16 attempts per configuration. A timeout or provider refusal counts as an incomplete attempt, not a grading failure.
- **Time, model calls, input tokens and cost** are totals for the 14 tasks every configuration finished, including runs that failed grading.

| Code mode | Pass rate | Total time | Grading failures | Model calls | Input tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|
| Bash | 10/16 (62.5%) | 2502.3 s | 4/16 (25%) | 221 | **5.78M** | $9.39 |
| Starlark | 11/16 (68.75%) | 2321.9 s | 4/16 (25%) | 286 | 7.94M | $9.67 |
| OCaml | **13/16 (81.25%)** | **2138.6 s** | **3/16 (18.75%)** | **211** | 6.14M | **$8.93** |
| JavaScript | 10/16 (62.5%) | 2275.6 s | 4/16 (25%) | 239 | 7.29M | $9.72 |
| Codex | 10/16 (62.5%) | 2504.8 s | 4/16 (25%) | 339 | 14.22M | $13.29 |

Across the 14 completed tasks, Freehands with OCaml used 38% fewer model calls and cost an estimated 33% less than Codex. OCaml passed 11 of these tasks; the others passed 10. The difference was [a grading issue in Requests](docs/benchmarks.md#single-agent-tasks): all five passed the target tests, but four failed an unrelated check against a stale file.

<details>
<summary>Results by task and totals for the 10 tasks every configuration passed</summary>

Times are in seconds. Bold marks the fastest passing run for each task. `F` indicates a grading failure. The 14-task totals exclude Tauri and Tree-sitter because some runs did not finish.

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

On the 10 tasks all five configurations passed, total times ranged from 1,316 to 1,368 seconds. Each Freehands mode used fewer model calls and cost less than Codex on this subset.

| Code mode | Pass rate | Total time | Model calls | Est. cost |
|---|---:|---:|---:|---:|
| Bash | 10/10 (100%) | 1321.3 s | **130** | **$5.31** |
| Starlark | 10/10 (100%) | 1317.1 s | 168 | $5.38 |
| OCaml | 10/10 (100%) | 1368.4 s | 139 | $5.65 |
| JavaScript | 10/10 (100%) | **1316.2 s** | 149 | $5.64 |
| Codex | 10/10 (100%) | 1316.9 s | 182 | $7.01 |

</details>

### Peering on vs off

We ran five PeerBench scenarios with peering enabled and disabled. In both conditions, two agents used the same Freehands build and independent OCaml notebooks to implement different features in one checkout. With peering disabled, the agents still saw each other's changes on disk but did not share plans or reservations.

We graded the combined changes with two feature checks per scenario. Total time is the sum of the five scenario durations. Each scenario ends when the last agent finishes. Token counts and costs include both agents.

| Freehands | Check pass rate | Total time | Input tokens | Reasoning tokens | Est. cost |
|---|---:|---:|---:|---:|---:|
| Unpeered | 9/10 (90%) | 857.58 s | 3,131,284 | 27,560 | $6.86 |
| Peered | 9/10 (90%) | **671.05 s** | **2,217,490** | **20,802** | **$5.63** |
| **Savings** | No change | **21.8%** | **29.2%** | **24.5%** | **18.0%** |

Peered pairs finished sooner and cost less in all five scenarios. Both configurations passed the same nine checks. One scenario accounted for half the time saved. The configurations also differed in [how they reused previous model responses](docs/peering.md#peering-benchmark), so the comparison does not isolate the effect of peering alone.

### PeerBench by code mode vs Codex

A [separate comparison](docs/benchmarks.md#peerbench) used three scenarios with two or three agents each. Freehands sessions used peering. Codex sessions shared only the checkout. Every configuration passed all checks on two scenarios and missed the same check on the third.

| Code mode | Check pass rate | Total time | Model calls | Input tokens | Est. cost |
|---|---:|---:|---:|---:|---:|
| Bash | 9/10 (90%) | 1231.75 s | 257 | 8.36M | $11.15 |
| Starlark | 9/10 (90%) | 1221.33 s | 251 | 7.64M | $10.52 |
| OCaml | 9/10 (90%) | 1192.23 s | **207** | **6.85M** | **$10.14** |
| JavaScript | 9/10 (90%) | 1164.53 s | 224 | 7.45M | $10.33 |
| Codex | 9/10 (90%) | **1126.71 s** | 310 | 13.69M | $12.75 |

[Session guide](docs/getting-started.md#shared-context) | [Code modes](docs/code_modes.md) | [Peering](docs/peering.md) | [Model settings](docs/models.md) | [Desktop](gui/README.md)
