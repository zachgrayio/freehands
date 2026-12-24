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
- **[Code Modes](docs/code-modes.md)** give the agent multiple language runtimes (OCaml, JavaScript, Starlark, C++, SQL and Bash). Persistent modes (`persistent = true`) use a collaborative notebook model that empowers the model to keep state and build abstractions across turns—while letting you follow its work or run your own cells in the same live session.
- **[Collaborative Context Management](#view-and-edit-context)** lets you inspect the model's working transcript and surgically edit items without changing chat history.

The architecture behind all of this is described in the [Visual Guide to Freehands](docs/visual-guide.md).

## Who should care?

- Anyone interested in maximizing agent token efficiency and cutting latency (see [Benchmarks](#benchmarks))
- Engineers running multiple concurrent agents in one checkout who want to skip juggling Git worktrees via [peering](docs/peering.md)
- Power users who want to collaborate directly with the model on heavy incremental tasks such as large datasets using persistent [code modes](docs/code-modes.md#share-a-repl) and [SQL (DuckDB)](code_modes/sql/README.md)
- [Windows users](#windows-support) interested in the original Microsoft Freehand concept
- Harness and LLM researchers
  - Pluggable [code modes](docs/code-mode-protocol.md) allow rapid prototyping with novel runtimes for the agent to operate natively, without modifying the harness
  - Study [the tools models build for themselves](docs/what-the-model-doin.md) and interact with them in live [notebooks](docs/code-modes.md#share-a-repl)
  - Automatic coordination between models on overlapping tasks via [peering](docs/peering.md) opens another emergent behavior worth further study
  - Self-managed context (credit again to [Microsoft's Freehand](https://arxiv.org/abs/2612.02442)) is a promising direction for long-horizon agent workflows

## Getting started

### 1. Download a release

Download the archive for your platform (`freehands-linux-x86_64.tar.gz`, `freehands-macos-arm64.tar.gz`, or `freehands-windows-x64.zip`) from [GitHub Releases](https://github.com/zachgrayio/freehands/releases), extract it to a private directory, and add that directory to `PATH`. Keep the `freehands` binary alongside its workers, `code_modes/`, `optional_code_modes/`, and `clang_resources/`.

Every release bundles the terminal, desktop GUI and all six code modes (Bash, C++, JavaScript, OCaml, Starlark and [SQL (DuckDB)](code_modes/sql/README.md))—no external OCaml, Node.js, DuckDB or C++ toolchain is required.

#### Windows support

Unlike the reference implementation of the original research, Freehands is a high-performance native application with first-class Windows support.

### 2. Sign in and launch

```sh
freehands login              # ChatGPT OAuth (or set OPENAI_API_KEY)
freehands                    # Launch the TUI in the current project directory
freehands --gui              # Launch the native desktop GUI instead
```

Run `freehands code_mode list` to see installed and pending [code mode providers](#install-a-code-mode-provider), or `freehands doctor` to verify auth.

- **TUI (`freehands`):** Runs directly inside your terminal emulator, one session per process—ideal for terminal workflows, multiplexers and SSH.
- **Desktop GUI (`freehands --gui`):** Opens a native GPU-rendered window (no terminal spawned) with a workspace chooser and sidebar that hosts multiple concurrent sessions inside one process ([desktop guide](gui/README.md)). Both frontends share the same agent loop, notebooks, context editor and peering.
- **ACP editors (`freehands acp`):** Connect JetBrains AI Chat or other [Agent Client Protocol editors](docs/acp.md).

**Once enabled, tools run as your user without a sandbox or per-call confirmation.** Only run Freehands in environments you trust.

### 3. Start chatting

Describe a task in plain language. In [Auto mode](docs/code-modes.md#auto-mode) (default), Freehands picks the right code mode for each step—running Bash, OCaml, JavaScript, Starlark, C++ and SQL (DuckDB) in one conversation with syntax-highlighted source and live resource meters right in the transcript.

![Midnight theme: one Auto chat executing Bash, OCaml, JavaScript, Starlark, C++ and SQL (DuckDB) code modes inline](docs/images/auto.png)

### Build from source

Building from source uses Bazel. Install [Bazelisk and the native prerequisites](docs/getting-started.md#build-from-source), then run from the repository root:

```sh
bazel run -c opt //tools/distribution:install
```

The first build compiles LLVM and DuckDB from source and caches them. By default this installs to `~/.local` on Linux/macOS (linking `~/.local/bin/freehands`) or `%LOCALAPPDATA%\Programs\Freehands` on Windows; pass `-- --root DIR` for a custom location. For development without installing, run `bazel build //:freehands`, `bazel run //:freehands`, or `bazel run //:freehands -- --gui`.

## Working with Freehands

### Pluggable Code Mode Protocol

Each code mode is a worker process that exchanges framed JSON with Freehands over pipes. You can install a third-party worker without rebuilding Freehands. To write one, start with the [Python example](code_modes/examples/python/README.md) and the [protocol v1 reference](docs/code-mode-protocol.md).

#### Install a code mode provider

**The six bundled modes work without mise.** Freehands also ships the worker files for two optional modes: [Babashka](code_modes/examples/babashka/README.md) (Clojure) and [nbb](code_modes/examples/nbb/README.md) (ClojureScript). Neither runtime is downloaded or added to Auto by default.

**Switch this session:** Type `/code ` (with a space) or click the code mode in the composer. Choose `/code babashka` or `/code nbb`. Entries marked **Install via mise** open the same confirmation as Settings. With [mise](https://mise.jdx.dev/) on `PATH`, choose **Yes** to install, verify and switch. **No**, **Esc** or a failed install leaves your current mode and bindings intact. Switching resets live bindings and does not change your Auto list.

**Enable one or both in Auto:** At startup, Auto lists the optional modes still missing. This message does not start an installation.

1. Put a current version of [mise](https://mise.jdx.dev/) on `PATH` where Freehands can find it.
2. Open `/settings` in the terminal or **Settings** on the desktop. Under `auto_providers`, check one or both providers, then choose **Apply**.
3. Review each source directory and choose **Yes** for each provider you want to install via mise. Freehands downloads the locked runtime and checks the worker. For nbb this includes Node.js and the npm dependencies. No `mise use`, `npm install`, or `code_mode add` is needed.

**No** is the default. During installation, **Cancel** or **Esc** stops the current install and returns to the draft without applying it. Already completed installations remain available. Re-enabling an installed provider does not reinstall it.

**CLI alternative:**

```sh
freehands code_mode list                # Read manifests only; show pending providers
freehands code_mode install babashka    # Or: freehands code_mode install nbb
freehands --tool babashka               # Or: freehands --tool nbb
```

**Not listed?** Use a build that includes `optional_code_modes/` beside the executable. For a third-party provider, review the worker, launchers and dependencies first. Place the files under `$FREEHANDS_HOME/code_modes/NAME/` (default `~/.freehands/code_modes/NAME/`). The folder name must match `name` in `plugin.toml`. A provider that uses no tool placeholders and points to an available executable is ready to select. Keep providers outside workspaces the agent edits. Freehands does not search project folders for them.

**Prefer to keep the provider elsewhere?** Use `add` for an existing checkout or an externally managed directory. The directory can have any name. Freehands reads the provider ID from `plugin.toml` and asks before installing runtime tools.

```sh
freehands code_mode add ~/repos/my-provider
```

**What gets written?** `add` and `install` save a resolved manifest at `$FREEHANDS_HOME/code_modes/NAME.toml`. Neither command copies the worker, edits `config.json`, or enables the provider in Auto. Keep the original files in place. A drop-in provider that needs no installation uses its `plugin.toml` directly.

**When is mise needed?** Only for providers with `mise.toml` and a `{tool:NAME}` placeholder in the command or arguments. Install mise on `PATH` and make sure the provider includes `mise.lock` alongside `mise.toml`. After approval, Freehands runs `mise install --locked`, resolves executable paths with `mise which`, and checks the worker before saving the registration. A failed check leaves no new registration. Normal execution uses the resolved paths directly, without invoking mise. See [locked runtime tools](docs/code-mode-protocol.md#install-locked-runtime-tools-with-mise) for manifest and lockfile examples.

For unattended installation, pass `--yes` to `add` or `install` **only after reviewing the provider**. The older `add NAME DIRECTORY` syntax still works; `add --mise NAME DIRECTORY` explicitly approves installation.

#### Select, update or remove a provider

```sh
freehands code_mode check babashka       # Start the worker and verify its handshake
freehands --tool babashka                # Use only this provider for one session
freehands --auto-providers bash,babashka # Use exactly these two providers in Auto
```

[Auto](docs/code-modes.md#auto-mode) uses only bundled providers by default. To persist your selection, choose `auto_providers` in Settings and click **Apply**, or merge these fields into `$FREEHANDS_HOME/config.json`:

```json
{"tool": "auto", "auto_providers": ["bash", "babashka"]}
```

The list replaces the default set. **Apply** updates a live Auto session between turns unless `--auto-providers` or `FREEHANDS_AUTO_PROVIDERS` pins the list. After editing the file directly, run `/code auto` to reload it.

- **Remove:** First deselect the provider in Settings. `freehands code_mode remove babashka` deletes only the managed `babashka.toml`, not the worker or shared mise tools. An optional provider or a drop-in provider left in place becomes pending again. Move a drop-in folder out of `code_modes/` to stop discovery.
- **Update:** If you move a registered provider or change its manifest or locked tools, remove the registration, repeat `add` or `install`, and restart Freehands.

### Peering

Open **Peers** (`/peers`) to follow concurrent sessions in the same checkout—live plans, active path reservations and completed peer edits.

![Dracula theme: Peers shows two plans, a lock on export.js and the release of search.js](docs/images/peers.png)

### Code Modes

Persistent code modes ([OCaml](docs/images/ocaml.png), [Starlark](docs/images/starlark.png), [JavaScript](docs/images/code.png), [C++](code_modes/cpp/README.md) and [SQL (DuckDB)](code_modes/sql/README.md), alongside stateless [Bash](docs/images/bash.png)) use a collaborative notebook model so the model can retain data and build helpers across turns. Open **Code** (`/code`) to switch between every active language tab (`Alt+1`–`6`), inspect live bindings in **Environment**, or run your own cells between turns using the agent's variables and views.

![Midnight theme: the Code view after the Auto chat above, with all six language tabs active, the agent's OCaml cell and its live files binding in Environment](docs/images/code-auto.png)

### View and Edit Context

In **Context** (`/context`), remove noisy tool calls and outputs from the model's working transcript while preserving chat history and live notebook state ([details](docs/getting-started.md#shared-context)).

![Paper theme: reviewing a call and its paired output before removing them from the working context](docs/images/context.png)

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

## Code Mode Overhead

Interpreters and JIT have overhead, one of the tradeoffs of code mode, but when managed carefully, it's negligible against long API calls.

Persistent code modes keep their runtime resident in memory avoidiing per-call process spawn and compiler startup, and speculative pooling prepares disposable instances where needed while waiting on the model.

Wire-protocol medians (`-c opt` release workers, Windows x64, Intel Core i9-14900K):

| Code mode | Runtime | Startup | Warm `eval` | Prewarmed `inspect` | Cold `inspect` |
|---|---|---:|---:|---:|---:|
| **Starlark** | Resident interpreter | 5.40 ms | **208 µs** | **409 µs** | 5.85 ms |
| **JavaScript** | Resident V8 | 7.12 ms | **265 µs** | 1.82 ms | 9.02 ms |
| **OCaml** | Resident bytecode toplevel | 140 ms | **929 µs** | 960 µs | 146 ms |
| **SQL** | Resident DuckDB | 23.4 ms | **14.6 ms** | — | 28.2 ms |
| **[C++](code_modes/cpp/README.md)** | In-process Clang + LLVM ORC JIT | 403 ms | **15.0 ms** | 13.5 ms | 414 ms |
| **Bash** | Fresh Git Bash shell per call | 2.99 ms | 20.7 ms | — | 23.2 ms |


See [Protocol benchmarks](docs/code-mode-protocol.md#protocol-benchmarks) for full latency, throughput, and inspector-pool results (plus reproduction commands), and [code_modes/cpp/README.md](code_modes/cpp/README.md) for the portable zero-SDK C++ JIT design.

## Providers and Integrations

- Currently supports OpenAI via API key or ChatGPT OAuth, and other providers have been proven out via standard adapter tools.
- To use Claude with an Anthropic API key, run [CLIProxyAPI as a local bridge](docs/cliproxyapi-setup.md).
- Native support for other providers is on the roadmap, and PRs are welcome.

## Unleashing frontier models

[What the model doin?](docs/what-the-model-doin.md) Observations of novel tool creation in code mode across evaluation runs.

## License

Freehands is licensed under the [MIT License](LICENSE). Third-party components retain their own licenses; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
