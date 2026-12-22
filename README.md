<h1 align="center">
  <img src="icons/sidebar.png" width="120" height="60" alt=""><br>
  Freehands
</h1>

<p align="center">
  A fast, token-efficient coding agent for the terminal, desktop and ACP-compatible editors.
</p>

<p align="center">
  <a href="#novel-contributions">Novel Contributions</a> &nbsp; / &nbsp;
  <a href="#getting-started">Get started</a> &nbsp; / &nbsp;
  <a href="#working-with-freehands">Workflow</a> &nbsp; / &nbsp;
  <a href="#benchmarks">Benchmarks</a> &nbsp; / &nbsp;
  <a href="docs/README.md">Documentation</a>
</p>

Freehands builds on two ideas from Microsoft's [Freehand](https://arxiv.org/abs/2612.02442): the model interacts with the repository through a single tool (Bash in the freehand paper), and manages its own working context.

Freehands extends the single-tool approach to other programming languages through multiple code-modes, allowing the agent to select the most suitable language for a given task, such as SQL (DuckDB) for analytics tasks, directly emitting code which the runtime evaluates without the need to install tools and write wrapper programs and then invoke them with bash. Freehands also introduces peering, a collaboration model that lets independent agents work concurrently on overlapping tasks in one checkout, without separate worktrees or a subsequent merge.

## Novel Contributions

- **[Peering](docs/peering.md)** coordinates edits through path reservations and change tracking. Freehands rejects stale writes so agents can revise their plans against the latest files.
- **[Collaborative Notebooks](docs/collaborative-notebooks.md)** give the agent a persistent interpreter for writing and running code. You can follow its work or run your own cells using the variables and functions it defined.
- **[Pluggable Code Mode Protocol](docs/code-mode-protocol.md)** lets developers add a new interpreter as a standalone executable without modifying the agent runtime.
- **[Collaborative Context Management](#view-and-edit-context)** lets you inspect the model's working transcript surgically edit items without changing the chat history.

## Getting started

**Building from source requires Bazel.** Install [Bazelisk and the native prerequisites](docs/getting-started.md#build-from-source), then run from the repository root:

```sh
bazel run -c opt //tools/distribution:install
```

Every build includes the terminal, desktop, Bash, C++, JavaScript, OCaml, Starlark and [SQL (DuckDB)](code_modes/sql/README.md). The first build compiles LLVM and DuckDB from source. Bazel caches those actions for later builds.

| Goal | Command |
|---|---|
| Install to a custom location | `bazel run -c opt //tools/distribution:install -- --root DIR` |
| Build without installing | `bazel build //:freehands` |
| Run in the current directory | `bazel run //:freehands` |
| Run the desktop | `bazel run //:freehands -- --gui` |

On Linux and macOS, the installer places the bundle in `~/.local/lib/freehands` and links `~/.local/bin/freehands`. On Windows, it installs directly into `%LOCALAPPDATA%\Programs\Freehands`. Add `~/.local/bin` (Linux/macOS) or `%LOCALAPPDATA%\Programs\Freehands` (Windows) to `PATH` if needed, then run `freehands login`. Check the installed providers with `freehands code_mode list`.

From your project directory, run `freehands` for the terminal or `freehands --gui` for the desktop. To connect an editor, see [Agent Client Protocol (ACP) setup](docs/acp.md).

**Tools run as your user, without a sandbox or confirmation.** Only run Freehands in environments you trust.

## Working with Freehands

### Collaborative Notebooks

You and the agent share a live notebook in [OCaml](docs/images/ocaml.png), JavaScript, [Starlark](docs/images/starlark.png), [C++](code_modes/cpp/README.md) and [SQL (DuckDB)](code_modes/sql/README.md). Open **Code** to inspect the agent's work or run your own cells between turns. [Bash](docs/images/bash.png) starts a fresh shell per call.

Switch to SQL with `/code sql` to query CSV, JSON or Parquet files. You can reuse a view the agent created, run several queries in one cell and export the last result as CSV.

Example: in the [JavaScript notebook](docs/collaborative-notebooks.md#share-a-repl), the agent saves two routes in `slow`: `/search` (230 ms) and `/export` (410 ms). Open **Code** (`/code`) and run `slow[1].ms - 100` to see how far `/export` exceeded the 100 ms budget: 310 ms.

![Midnight theme: two agent cells followed by your calculation in the JavaScript REPL](docs/images/code.png)

### View and Edit Context

Freehands extends Freehand's model-managed context with [direct user edits](docs/getting-started.md#shared-context). In **Context** (`/context`), remove the route lookup and its output while keeping the agent's summary. Your chat history and the live `slow` variable remain intact.

![Paper theme: reviewing a call and its paired output before removing them from the working context](docs/images/context.png)

### Peering

Open **Peers** (`/peers`) to follow concurrent edits. One agent has released `search.js` after working on the search cache. Another holds `export.js` while implementing streaming.

![Dracula theme: Peers shows two plans, a lock on export.js and the release of search.js](docs/images/peers.png)

## Benchmarks

We used GPT-6.3-Astra at high reasoning effort for all trials. We report one run per configuration and task or scenario, so the results do not measure run-to-run variation. Times exclude setup and grading. Costs are estimates based on API pricing, not subscription charges.

### Code modes vs Codex

We tested five fixed modes, Auto and Codex CLI 0.178.0 on eight SWE-bench Verified tasks and eight SWE-Gen Rust tasks. C++ and Auto ran separately on [later builds](docs/benchmarks.md#single-agent-tasks).

- **Pass and failure rates** use all 16 attempts per configuration. A timeout or provider refusal counts as an incomplete attempt, not a grading failure.
- **Time, model calls, input tokens and cost** are totals for the 14 tasks every configuration finished, including runs that failed grading.

| Code mode | Pass rate | Total time | Grading failures | Model calls | Input tokens | Est. cost |
|---|---:|---:|---:|---:|---:|---:|
| Bash | 10/16 (62.5%) | 2502.3 s | 4/16 (25%) | 221 | **5.78M** | $9.39 |
| Starlark | 11/16 (68.75%) | 2321.9 s | 4/16 (25%) | 286 | 7.94M | $9.67 |
| OCaml | **13/16 (81.25%)** | **2138.6 s** | **3/16 (18.75%)** | **211** | 6.14M | $8.93 |
| JavaScript | 10/16 (62.5%) | 2275.6 s | 4/16 (25%) | 239 | 7.29M | $9.72 |
| C++ | 10/16 (62.5%) | 2385.9 s | 4/16 (25%) | 252 | 6.53M | $8.78 |
| Auto | 11/16 (68.75%) | 2259.7 s | 4/16 (25%) | 226 | 6.11M | **$8.66** |
| Codex | 10/16 (62.5%) | 2504.8 s | 4/16 (25%) | 339 | 14.22M | $13.29 |

OCaml passed the most tasks overall (13/16). On the 14 shared completions, Auto had the lowest estimated cost ($8.66), 34.8% below Codex. OCaml's one extra pass on this subset reflects a [grading issue in Requests](docs/benchmarks.md#grading-notes).

<details>
<summary>Results by task and totals for the 10 tasks every configuration passed</summary>

Times are in seconds. Bold marks the fastest passing run for each task. `F` indicates a grading failure. The 14-task totals exclude Tauri and Tree-sitter because some runs did not finish.

| Suite | Problem | Bash | Starlark | OCaml | JS | C++ | Auto | Codex |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| SWE-bench Verified | Flask: blueprint names | 34.1 | 33.5 | 40.3 | 36.4 | **30.6** | 34.6 | 40.2 |
| SWE-bench Verified | Sphinx: enum defaults | 52.0 | 82.2 | 79.8 | 50.9 | 56.5 | **45.0** | 61.0 |
| SWE-bench Verified | scikit-learn: predictions | 69.3 | **65.2** | 66.9 | 88.1 | 70.7 | 85.8 | 88.5 |
| SWE-bench Verified | Astropy: SkyCoord errors | **41.4** | 73.3 | 44.0 | 52.2 | 49.8 | 46.5 | 76.7 |
| SWE-bench Verified | Matplotlib: missing year | 43.3 | 43.1 | **37.4** | 39.1 | 39.3 | 46.8 | 46.9 |
| SWE-bench Verified | Requests: proxy auth | 279.5 F | 99.9 F | **55.6** | 52.2 F | 64.1 F | 58.2 F | 153.8 F |
| SWE-bench Verified | SymPy: matrix printing | 326.9 F | 323.2 F | 277.2 F | 313.9 F | 347.3 F | 306.4 F | 225.7 F |
| SWE-bench Verified | Pylint: type hints | 332.6 F | 317.1 F | 227.2 F | 370.3 F | 323.6 F | 310.5 F | 371.1 F |
| SWE-Gen Rust | nom: parse errors | 42.1 | 41.0 | 45.5 | 38.4 | 36.5 | **34.9** | 52.0 |
| SWE-Gen Rust | Rayon: iterators | **237.6** | 241.4 | 243.4 | 247.9 | 264.2 | 248.5 | 281.2 |
| SWE-Gen Rust | thiserror: macros | 198.4 | 182.8 | 152.8 | **151.2** | 185.1 | 184.7 | 169.5 |
| SWE-Gen Rust | rustls: negotiation | 242.0 F | 264.7 F | 210.1 F | 223.0 F | 251.4 F | 272.5 F | 437.2 F |
| SWE-Gen Rust | mdBook: lazy search | 205.2 | **177.8** | 231.7 | 213.0 | 250.7 | 253.2 | 201.4 |
| SWE-Gen Rust | Cargo: unused fields | 397.9 | 377.0 | 426.4 | 398.9 | 416.2 | 332.2 | **299.5** |
| SWE-Gen Rust | Tauri: cookies | Timeout | Timeout | **538.0** | Timeout | Timeout | Timeout | Timeout |
| SWE-Gen Rust | Tree-sitter: WASM realloc | Refused | 286.9 | 329.2 | Refused | Refused | **213.5** | Refused |

On the 10 tasks every configuration passed, Auto finished 4.1 seconds ahead of JavaScript and cost an estimated 28.3% less than Codex.

| Code mode | Pass rate | Total time | Model calls | Est. cost |
|---|---:|---:|---:|---:|
| Bash | 10/10 (100%) | 1321.3 s | **130** | $5.31 |
| Starlark | 10/10 (100%) | 1317.1 s | 168 | $5.38 |
| OCaml | 10/10 (100%) | 1368.4 s | 139 | $5.65 |
| JavaScript | 10/10 (100%) | 1316.2 s | 149 | $5.64 |
| C++ | 10/10 (100%) | 1399.5 s | 156 | $5.19 |
| Auto | 10/10 (100%) | **1312.1 s** | 147 | **$5.03** |
| Codex | 10/10 (100%) | 1316.9 s | 182 | $7.01 |

</details>

### SQL data analysis: DABstep

We compared four configurations on nine [DABstep](docs/benchmarks.md#dabstep) questions about payment volumes and fees. Auto started all nine in SQL.

| Agent | Pass rate | Total time | Model calls | Input tokens | Est. cost |
|---|---:|---:|---:|---:|---:|
| Codex | 8/9 (88.9%) | 306.5 s | 53 | 761,628 | $1.27 |
| Freehand (Python) | 8/9 (88.9%) | 265.3 s | 53 | **217,414** | **$0.95** |
| Freehands SQL | 8/9 (88.9%) | 250.0 s | **46** | 236,683 | $0.97 |
| Freehands Auto | 8/9 (88.9%) | **224.1 s** | 58 | 370,188 | $0.98 |

<details>
<summary>Results by problem (seconds; F = failed grading)</summary>

| Benchmark | Problem | Codex | Freehand (Python) | Freehands SQL | Freehands Auto |
|---|---|---:|---:|---:|---:|
| DABstep | 8: Most common shopper interaction | 22.6 | 18.3 | 14.7 | **13.7** |
| DABstep | 21: Highest mean transaction value by merchant | 20.8 | 21.5 | 17.6 | **13.4** |
| DABstep | 38: Transaction share of the top two merchants | 22.1 | 21.8 | **14.1** | 16.6 |
| DABstep | 178: Mean transaction value by IP country | 30.1 | 29.0 | 17.4 | **16.6** |
| DABstep | 1472: Fee IDs by account type and ACI | 26.0 F | 28.4 F | 25.2 F | 19.2 F |
| DABstep | 1513: Cheapest card scheme for EUR 1,000 | 22.2 | 18.1 | **13.7** | 16.6 |
| DABstep | 1702: Applicable fee IDs on day 200 | 48.0 | 35.4 | **32.6** | 34.4 |
| DABstep | 1819: September fee total | 43.8 | **41.2** | 65.3 | 45.0 |
| DABstep | 2528: Annual fee change after reclassification | 70.9 | 51.7 | 49.4 | **48.6** |

</details>

### Peering on vs off

Two agents implemented different features in one checkout across five scenarios. With peering off they still saw each other's changes on disk, but shared no plans or reservations. Time is the sum of the five scenario durations, each ending at the last handoff. Tokens and estimated costs include both agents. Bold marks lower totals within each pair.

| Code mode | Peering | Checks passed | Total time | Input tokens | Reasoning tokens | Est. cost |
|---|---|---:|---:|---:|---:|---:|
| OCaml | Off | 9/10 | 857.58 s | 3,131,284 | 27,560 | $6.86 |
| OCaml | On | 9/10 | **671.05 s** | **2,217,490** | **20,802** | **$5.63** |
| C++ | Off | 9/10 | **1262.53 s** | **2,959,829** | 28,636 | **$5.70** |
| C++ | On | 9/10 | 1359.18 s | 3,279,255 | **20,904** | $5.80 |
| Auto | Off | 9/10 | 1537.31 s | **2,573,815** | 27,990 | **$5.48** |
| Auto | On | 9/10 | **1091.15 s** | 2,993,128 | **20,645** | $5.78 |

With peering on, OCaml took **21.8% less time** and cost **18.0% less**. Auto took **29.0% less time** and cost 5.5% more. C++ used **27.0% fewer reasoning tokens** but took 7.7% more time. The runs used different builds and protocols, and [response reuse differed within each pair](docs/peering.md#benchmark-details).

### PeerBench by code mode vs Codex

A [separate comparison](docs/benchmarks.md#peerbench) used three scenarios with two or three agents each. Freehands sessions used peering; Codex sessions shared only the checkout. C++ and Auto used synchronized `exec` in later runs; the original four Freehands modes used ACP. Every configuration passed all checks on two scenarios and missed the same check on the third.

| Code mode | Check pass rate | Total time | Model calls | Input tokens | Est. cost |
|---|---:|---:|---:|---:|---:|
| Bash | 9/10 (90%) | 1231.75 s | 257 | 8.36M | $11.15 |
| Starlark | 9/10 (90%) | 1221.33 s | 251 | 7.64M | $10.52 |
| OCaml | 9/10 (90%) | 1192.23 s | **207** | **6.85M** | **$10.14** |
| JavaScript | 9/10 (90%) | 1164.53 s | 224 | 7.45M | $10.33 |
| C++ | 9/10 (90%) | 1565.15 s | 304 | 10.61M | $12.06 |
| Auto | 9/10 (90%) | 1233.81 s | 233 | 7.87M | $10.53 |
| Codex | 9/10 (90%) | **1126.71 s** | 310 | 13.69M | $12.75 |

## Known Issues

- The worktree management is a little brittle and needs cleaned up, the convenience methods there don't always succeed. (But you don't need it if you use peering!)
- GUI Workspaces list shows stale workspaces after sessions are removed
- branch change in TUI isn't reflected until the end of a turn

## Providers and Integrations

- Currently supports OpenAI via API Key or ChatGPT OAuth. PRs are welcome.
- To use Claude with an Anthropic API key, run [CLIProxyAPI as a local bridge](docs/cliproxyapi-setup.md).

## License

Freehands is licensed under the [MIT License](LICENSE). Third-party components retain their own licenses; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
