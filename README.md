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

Freehands extends the single-tool approach across multiple programming languages with [Auto mode](docs/collaborative-notebooks.md#auto-mode) (default), allowing the agent to select the most suitable language for a given task—such as [SQL (DuckDB)](code_modes/sql/README.md) for analytics—directly emitting code evaluated by the runtime without installing tools or writing wrapper scripts to invoke through Bash. It also introduces [peering](docs/peering.md), letting independent agents work concurrently on overlapping tasks in one checkout without separate worktrees or a subsequent merge.

## Novel Contributions

- **[Peering](docs/peering.md)** coordinates concurrent edits through path reservations and change tracking, rejecting stale writes so agents revise plans against current files.
- **[Collaborative Notebooks](docs/collaborative-notebooks.md)** give the agent persistent interpreters (OCaml, JavaScript, Starlark, C++, SQL) alongside Bash. You can follow its work or run your own cells in the same live session.
- **[Pluggable Code Mode Protocol](docs/code-mode-protocol.md)** lets you add a new interpreter as a standalone executable without modifying the host.
- **[Collaborative Context Management](#view-and-edit-context)** lets you inspect the model's working transcript and surgically edit items without changing chat history.

## Getting started

**Building from source requires Bazel.** Install [Bazelisk and the native prerequisites](docs/getting-started.md#build-from-source), then run from the repository root:

```sh
bazel run -c opt //tools/distribution:install
```

Every build includes the terminal, desktop and all six bundled code modes (Bash, C++, JavaScript, OCaml, Starlark and [SQL (DuckDB)](code_modes/sql/README.md)). The first build compiles LLVM and DuckDB from source and caches them for later builds.

| Goal | Command |
|---|---|
| Install to a custom location | `bazel run -c opt //tools/distribution:install -- --root DIR` |
| Build without installing | `bazel build //:freehands` |
| Run in the current directory | `bazel run //:freehands` |
| Run the desktop | `bazel run //:freehands -- --gui` |

On Linux and macOS, the installer places the bundle in `~/.local/lib/freehands` and links `~/.local/bin/freehands`. On Windows, it installs directly into `%LOCALAPPDATA%\Programs\Freehands`. Add `~/.local/bin` (Linux/macOS) or `%LOCALAPPDATA%\Programs\Freehands` (Windows) to `PATH` if needed, then run `freehands login`. Check installed providers with `freehands code_mode list`.

From your project directory, run `freehands` for the terminal or `freehands --gui` for the desktop. To connect an editor, see [Agent Client Protocol (ACP) setup](docs/acp.md).

**Tools run as your user, without a sandbox or confirmation.** Only run Freehands in environments you trust.

## Working with Freehands

### Collaborative Notebooks

Share live notebooks in [OCaml](docs/images/ocaml.png), JavaScript, [Starlark](docs/images/starlark.png), [C++](code_modes/cpp/README.md) and [SQL (DuckDB)](code_modes/sql/README.md), or run fresh commands in [Bash](docs/images/bash.png). Open **Code** (`/code`) to follow the agent or run cells between turns using its live variables and views.

![Midnight theme: two agent cells followed by your calculation in the JavaScript REPL](docs/images/code.png)

### View and Edit Context

In **Context** (`/context`), remove noisy tool calls and outputs from the model's working transcript while preserving chat history and live notebook state ([details](docs/getting-started.md#shared-context)).

![Paper theme: reviewing a call and its paired output before removing them from the working context](docs/images/context.png)

### Peering

Open **Peers** (`/peers`) to follow concurrent sessions in the same checkout—live plans, active path reservations and completed peer edits.

![Dracula theme: Peers shows two plans, a lock on export.js and the release of search.js](docs/images/peers.png)

## Benchmarks

Single-run comparisons with GPT-6.3-Astra (high reasoning effort). Times exclude setup and grading; costs are API-price estimates. See [docs/benchmarks.md](docs/benchmarks.md) for full methodology, caveats and per-task breakdowns.

### Code modes vs Codex (16 SWE-bench Verified & SWE-Gen Rust tasks)

Pass rates cover all 16 tasks; time, calls, input tokens and cost cover the 14 tasks all configurations finished.

| Code mode | Pass rate | Total time | Model calls | Input tokens | Est. cost |
|---|---:|---:|---:|---:|---:|
| Bash | 10/16 (62.5%) | 2502.3 s | 221 | **5.78M** | $9.39 |
| Starlark | 11/16 (68.75%) | 2321.9 s | 286 | 7.94M | $9.67 |
| OCaml | **13/16 (81.25%)** | **2138.6 s** | **211** | 6.14M | $8.93 |
| JavaScript | 10/16 (62.5%) | 2275.6 s | 239 | 7.29M | $9.72 |
| C++ | 10/16 (62.5%) | 2385.9 s | 252 | 6.53M | $8.78 |
| Auto | 11/16 (68.75%) | 2259.7 s | 226 | 6.11M | **$8.66** |
| Codex | 10/16 (62.5%) | 2504.8 s | 339 | 14.22M | $13.29 |

- **[SQL data analysis (DABstep pilot)](docs/benchmarks.md#dabstep):** all four configurations passed 8/9 questions; Auto was fastest (**224.1 s** vs 306.5 s for Codex) and SQL/Auto cut input tokens by 51–69%.
- **[Peering on vs off (5 CooperBench pairs)](docs/benchmarks.md#peering-on-vs-off):** all pairs passed 9/10 checks; peering cut wall time by **21.8%** in OCaml and **29.0%** in Auto, and reasoning tokens by **27.0%** in C++.
- **[Multi-agent PeerBench vs Codex](docs/benchmarks.md#peerbench):** all modes passed 9/10 checks; OCaml cut input tokens by **50.0%** and estimated cost by **20.5%** vs Codex.

## Known Issues

- Worktree management convenience commands are still rough around the edges (peering is the recommended workflow for concurrent tasks).
- The desktop workspace list can show stale entries after sessions are removed.
- Git branch changes in the TUI update at the end of a turn.

## Providers and Integrations

- Currently supports OpenAI via API key or ChatGPT OAuth. PRs are welcome.

## License

Freehands is licensed under the [MIT License](LICENSE). Third-party components retain their own licenses; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
