# Freehands documentation

Start with [Getting started](getting-started.md) to install Freehands, sign in and open a project. For an illustrated architectural walkthrough of the harness loop, code modes, OS process supervision and shared-memory peering, see [A Visual Guide to Freehands](visual-guide.md). Tools run with your permissions, without a sandbox or confirmation.

## Work with the agent

- [Inline notebook](code-modes.md#inline-notebook): explore the default terminal and desktop view, expand cells, inspect variables and sort SQL results.
- [Code modes](code-modes.md): choose a language or let Auto pick per step; persistent modes use a collaborative notebook model where you can follow the agent's cells and run your own. See [OCaml](ocaml.md), [C++](../code_modes/cpp/README.md) or [SQL](../code_modes/sql/README.md) for provider details.
- [Working context](getting-started.md#shared-context): review and remove items from the model's next request without changing chat history. See [model settings](models.md) for reasoning effort and context budgets.
- [Peering](peering.md): coordinate overlapping edits in one checkout and understand how Freehands detects stale writes.
- [Claude via CLIProxyAPI](cliproxyapi-setup.md): use Claude models with an Anthropic API key.
- [Blood desktop](../blood/README.md#interactive-chat-and-notebooks), [Rust reference](../gui/README.md) and [ACP editors](acp.md): open sessions outside the terminal.

## Extend and evaluate Freehands

- [Pluggable code mode protocol](code-mode-protocol.md): architecture, wire protocol v1, registering a third-party worker, and [protocol benchmarks](code-mode-protocol.md#protocol-benchmarks) (see [code_modes/](../code_modes/README.md) for the bundled providers and [Optional code modes & mise](optional-code-modes-mise.md) for installing optional or third-party providers).
- [Bazel builds and tests](../bazel/README.md) and [development workflow](getting-started.md#development). See the [UI source map](../src/bin/freehands/ui/README.md) for frontend code and the [Buildkite guide](../.buildkite/README.md) for maintainer CI.
- [Rust and Blood host measurements](../evals/host-benchmarks.md): compare cold Bazel builds, executable sizes, terminal readiness, CPU and memory with the same local fixtures.
- [Benchmark results](benchmarks.md): compare coding modes with Codex, [SQL on DABstep](benchmarks.md#dabstep), and [peering on vs off](benchmarks.md#peering-on-vs-off).
- [Notebook reuse](what-the-model-doin.md): model-defined helpers and retained results across benchmark cells.
- [Harbor](../evals/README.md) and [PeerBench](../evals/peerbench/README.md): reproduce the analyses, run offline checks or plan live trials.
