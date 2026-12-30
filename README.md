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

Freehands builds on two ideas from Microsoft's [Freehand](https://arxiv.org/abs/2612.02442): the model interacts with the repository through a single code tool and manages its own working context.

We extend this paradigm by giving the model not just one code tool but an array of [code modes](docs/code-modes.md) which it can select from per task, interacting with the OS and project with the most suitable tool for the job at hand, as well as a persistent notebook model for stateful runtimes that empowers the model to build up its own abstractions and helpers throughout the session as needed. In the spirit of the original paper, the harness does not dictate any of this; it empowers the model to manage its own workflow as it sees fit.

Additionally, we introduce a simple, low-overhead collaboration protocol that allows multiple sessions in the same local workspace to easily coordinate conflicting tasks without disrupting one another, obviating the need for git worktrees per session and all the pain associated with them.

## Novel Contributions

- **[Pluggable Code Mode Protocol](docs/code-mode-protocol.md)** lets you add a new interpreter as a standalone executable without modifying the host.
- **[Peering](docs/peering.md)** coordinates concurrent edits through path reservations and change tracking, rejecting stale writes so agents revise plans against current files **eliminating the need for worktrees**, unless you prefer them, in which case they're fully supported.
- **[Code Modes](docs/code-modes.md)** let the agent choose among seven bundled runtimes, including [Blood](code_modes/blood/README.md), and optional providers such as [Python](code_modes/optional/python/README.md). In persistent modes, you and the agent can run cells and reuse each other’s variables and helpers in the same notebook.
- **[Collaborative Context Management](#view-and-edit-context)** lets you inspect the model's working transcript and surgically edit items without changing chat history.

The architecture behind all of this is described in the [Visual Guide to Freehands](docs/visual-guide.md).

## Who should care?

- Anyone interested in maximizing agent token efficiency and cutting latency (see [Benchmarks](#benchmarks))
- Engineers running multiple concurrent agents in one checkout who want to skip juggling Git worktrees via [peering](docs/peering.md)
- Power users who want to collaborate directly with the model on heavy incremental tasks such as large datasets using persistent [code modes](docs/code-modes.md#share-a-repl) and [SQL](code_modes/sql/README.md)
- [Windows users](#windows-support) interested in the original Microsoft Freehand concept
- Harness and LLM researchers
  - Pluggable [code modes](docs/code-mode-protocol.md) allow rapid prototyping with novel runtimes for the agent to operate natively, without modifying the harness
  - Study [the tools models build for themselves](docs/what-the-model-doin.md) and interact with them in live [notebooks](docs/code-modes.md#share-a-repl)
  - Automatic coordination between models on overlapping tasks via [peering](docs/peering.md) opens another emergent behavior worth further study
  - Self-managed context (credit again to [Microsoft's Freehand](https://arxiv.org/abs/2612.02442)) is a promising direction for long-horizon agent workflows

## Getting started

### 1. Download a release

Download the archive for your platform (`freehands-linux-x86_64.tar.gz`, `freehands-macos-arm64.tar.gz`, or `freehands-windows-x64.zip`) from [GitHub Releases](https://github.com/zachgrayio/freehands/releases), extract it to a private directory, and add that directory to `PATH`. Keep the `freehands` binary alongside its workers, `code_modes/`, `optional_code_modes/`, and `clang_resources/`.

Every release bundles the terminal, desktop GUI and seven code modes (Bash, [Blood](code_modes/blood/README.md), C++, JavaScript, OCaml, Starlark and [SQL](code_modes/sql/README.md)). None require an external language runtime or compiler.

#### Windows support

Unlike the reference implementation of the original research, Freehands is a high-performance native application with first-class Windows support.

### 2. Sign in and launch

```sh
freehands login              # ChatGPT OAuth (or set OPENAI_API_KEY)
freehands                    # Launch the TUI in the current project directory
freehands --gui              # Launch the native desktop GUI instead
```

Run `freehands code_mode list` to see installed and pending [code mode providers](docs/optional-code-modes-mise.md), or `freehands doctor` to verify auth.

- **TUI (`freehands`):** Runs directly inside your terminal emulator, one session per process—ideal for terminal workflows, multiplexers and SSH.
- **Desktop GUI (`freehands --gui`):** Opens a native GPU-rendered window (no terminal spawned) with a workspace chooser and sidebar that hosts multiple concurrent sessions inside one process ([desktop guide](gui/README.md)). Both frontends share the same agent loop, notebooks, context editor and peering.
- **ACP editors (`freehands acp`):** Connect JetBrains AI Chat or other [Agent Client Protocol editors](docs/acp.md).

**Once enabled, tools run as your user without a sandbox or per-call confirmation.** Only run Freehands in environments you trust.

### Build from source

This branch builds the [Blood host](blood/README.md) with Phosphor Red as its default theme. Saved theme preferences take precedence. The Rust host remains available as a reference for tests and benchmarks.

Building from source uses Bazel. Install [Bazelisk and the native prerequisites](docs/getting-started.md#build-from-source), then run from the repository root:

```sh
bazel run -c opt //tools/distribution:install
```

The first build compiles LLVM and DuckDB from source and caches them. By default this installs to `~/.local` on Linux/macOS (linking `~/.local/bin/freehands`) or `%LOCALAPPDATA%\Programs\Freehands` on Windows; pass `-- --root DIR` for a custom location. For development without installing, run `bazel build //:freehands`, `bazel run //:freehands`, or `bazel run //:freehands -- --gui`.

## Working with Freehands

**Math in replies.** The terminal and desktop show common LaTeX formulas as Unicode: `\(x^2 + \alpha\)` becomes `x² + α`. Use `$…$` or `\(…\)` inline, `$$…$$` or `\[…\]` for display math, or a `math` or `latex` fence. This is a text rendering, not a full TeX installation. Use backticks or an ordinary code fence to show literal syntax. Copying a response keeps its original Markdown.

### Pluggable Code Mode Protocol

Each code mode is a worker process that exchanges framed JSON with Freehands over pipes. You can install a third-party worker without rebuilding Freehands—start with the [protocol v1 reference](docs/code-mode-protocol.md).

Freehands also ships optional [Python](code_modes/optional/python/README.md) (NumPy and Polars), [Babashka](code_modes/optional/babashka/README.md) (Clojure) and [nbb](code_modes/optional/nbb/README.md) (ClojureScript) modes with locked runtime provisioning via [mise](https://mise.jdx.dev/)—see [Optional code modes & mise](docs/optional-code-modes-mise.md) for `/code`, Settings, CLI, and drop-in provider setup.

### Peering

Open **Peers** (`/peers`) to follow concurrent sessions in the same checkout—live plans, active path reservations and completed peer edits.

![Dracula theme: Peers shows two plans, a lock on export.js and the release of search.js](docs/images/peers.png)

### Code Modes

In [Auto mode](docs/code-modes.md#auto-mode), the agent picks a language for each step. The seven bundled modes are enabled by default. To add **Python** with NumPy and Polars, select it under `auto_providers` in `/settings`, choose **Apply** and approve the [mise installation](docs/optional-code-modes-mise.md).

| Session behavior | Code modes |
|---|---|
| Persistent, bundled | [Blood](docs/images/notebook/blood.png), [C++](docs/images/notebook/cpp.png), [JavaScript](docs/images/code.png), [OCaml](docs/images/ocaml.png), [SQL](docs/images/notebook/sql.png), [Starlark](docs/images/starlark.png) |
| Persistent, optional | [Python](docs/images/notebook/python.png), [Babashka](code_modes/optional/babashka/README.md), [nbb](code_modes/optional/nbb/README.md) |
| Fresh shell per call, bundled | [Bash](docs/images/bash.png) |

**Chat opens as a [notebook](docs/code-modes.md#inline-notebook) by default** in both the terminal and desktop app. Open a cell to inspect its code and output, use **Environment** and **Cells** in the right pane to inspect live bindings or jump to earlier steps, or choose a language from **Ask ▾** and press **Enter** to run your own cell locally without another model request. Use `/notebook` to switch to classic Chat and back without changing the agent's tools or resetting live bindings, or `/code` for a dedicated worksheet with language tabs.

![Auto · 8/8 in the terminal notebook: Blood counts weather stations and Python calculates the mean temperature with Polars. Both sets of bindings are visible in Environment.](docs/images/notebook/feature.png)

[All eight cells in this scripted example](docs/images/notebook/overview.png) · [Desktop view](docs/images/auto.png) · [SQL results](docs/images/notebook/sql.png)

### View and Edit Context

In **Context** (`/context`), remove noisy tool calls and outputs from the model's working transcript while preserving chat history and live notebook state ([details](docs/getting-started.md#shared-context)).

![Paper theme: reviewing a call and its paired output before removing them from the working context](docs/images/context.png)

## Benchmarks

Single-run comparisons with GPT-6.3-Astra (high reasoning effort). Times exclude setup and grading; costs are API-price estimates. See [docs/benchmarks.md](docs/benchmarks.md) for full methodology, caveats and per-task breakdowns.

### Code modes vs Codex (14 shared SWE-bench Verified & SWE-Gen Rust completions)

The table covers the 14 tasks completed by every configuration. [Full 16-task outcomes](docs/benchmarks.md#single-agent-tasks) include timeouts and refusals. Freehands [Python](code_modes/optional/python/README.md) used the worker at `10da908`; [Blood](code_modes/blood/README.md), Bash and Codex ran at `29ffa7c`. The other five configurations come from earlier runs.

| Code mode | Pass rate | Total time | Model calls | Input tokens | Est. cost |
|---|---:|---:|---:|---:|---:|
| Bash | 10/14 (71.4%) | 2514.9 s | 249 | 6.66M | $9.70 |
| Starlark | 10/14 (71.4%) | 2321.9 s | 286 | 7.94M | $9.67 |
| OCaml | **11/14 (78.6%)** | **2138.6 s** | **211** | 6.14M | $8.93 |
| JavaScript | 10/14 (71.4%) | 2275.6 s | 239 | 7.29M | $9.72 |
| C++ | 10/14 (71.4%) | 2385.9 s | 252 | 6.53M | $8.78 |
| Blood | 10/14 (71.4%) | 2355.8 s | 269 | 6.59M | $8.81 |
| Python | 10/14 (71.4%) | 2228.8 s | 250 | **6.09M** | **$8.17** |
| Auto | 10/14 (71.4%) | 2259.7 s | 226 | 6.11M | $8.66 |
| Codex | 10/14 (71.4%) | 2716.0 s | 344 | 15.34M | $14.33 |

- **[Data analysis (DABstep pilot)](docs/benchmarks.md#dabstep):** all eight configurations passed 8/9 questions. Freehands Python had the lowest total time (**210.9 s**) and estimated cost (**$0.90**). OCaml used the fewest calls (**45**) and SQL the fewest output tokens (**5,428**).
- **[Peering on vs off (5 CooperBench pairs)](docs/benchmarks.md#peering-on-vs-off):** peering cut wall time by **21.8%** in OCaml and **29.0%** in Auto, and cut reasoning tokens by **14–27%** across all five modes (OCaml, C++, Auto, Bash and Blood).
- **[Multi-agent PeerBench vs Codex](docs/benchmarks.md#peerbench):** all eight modes passed 9/10 checks; Blood was fastest (**1149.5 s** vs 1296.5 s for Codex) and OCaml cut input tokens by **54.8%** and estimated cost by **27.5%** vs Codex.

## Code Mode Overhead

These timings measure the worker, not the model. Startup includes launching the worker and completing its handshake. Warm `eval` measures a small arithmetic expression after initialization. Bash still starts a new shell for each call. A dash means the host does not prewarm that mode’s inspectors.

Wire-protocol medians for Freehands **v0.2.0** (`-c opt`, Linux x86-64, Intel Core i9-12900H):

| Code mode | Runtime | Startup | Warm `eval` | Prewarmed `inspect` | Cold `inspect` |
|---|---|---:|---:|---:|---:|
| [Starlark](code_modes/starlark/README.md) | Resident interpreter | 3.10 ms | 52.8 µs | 238 µs | 3.85 ms |
| [JavaScript](code_modes/javascript/README.md) | V8 | 6.61 ms | 67.9 µs | 1.99 ms | 8.81 ms |
| [SQL](code_modes/sql/README.md) | DuckDB | 15.7 ms | 290 µs | — | 16.1 ms |
| [Python](code_modes/optional/python/README.md) | CPython 3.13 (optional) | 29.8 ms | 297 µs | — | 30.4 ms |
| [Blood](code_modes/blood/README.md) | Typed bytecode VM | 25.2 ms | 843 µs | — | 26.6 ms |
| [OCaml](code_modes/ocaml/README.md) | Bytecode toplevel | 143 ms | 1.20 ms | 953 µs | 140 ms |
| [C++](code_modes/cpp/README.md) | Clang + LLVM ORC JIT | 295 ms | 4.53 ms | 4.90 ms | 318 ms |
| [Bash](code_modes/bash/README.md) | Fresh shell per call | 0.440 ms | 30.6 ms | — | 30.6 ms |

See [Protocol benchmarks](docs/code-mode-protocol.md#protocol-benchmarks) for file reads, throughput, the earlier Windows measurements and reproduction steps.

## Providers and Integrations

- Currently supports OpenAI via API key or ChatGPT OAuth, and other providers have been proven out via standard adapter tools.
- To use Claude with an Anthropic API key, run [CLIProxyAPI as a local bridge](docs/cliproxyapi-setup.md).
- Native support for other providers is on the roadmap, and PRs are welcome.

## Unleashing frontier models

[What the model doin?](docs/what-the-model-doin.md) Observations of novel tool creation in code mode across evaluation runs.

## License

Freehands is licensed under the [MIT License](LICENSE). Third-party components retain their own licenses; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
