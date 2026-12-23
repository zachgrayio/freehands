# Freehands documentation

Start with [Getting started](getting-started.md) to install Freehands, sign in and open a project. Tools run with your permissions, without a sandbox or confirmation.

## Work with the agent

- [Code modes](code-modes.md): choose a language or let Auto pick per step; persistent modes use a collaborative notebook model where you can follow the agent's cells and run your own. See [OCaml](ocaml.md), [C++](../code_modes/cpp/README.md) or [SQL (DuckDB)](../code_modes/sql/README.md) for provider details.
- [Working context](getting-started.md#shared-context): review and remove items from the model's next request without changing chat history. See [model settings](models.md) for reasoning effort and context budgets.
- [Peering](peering.md): coordinate overlapping edits in one checkout and understand how Freehands detects stale writes.
- [Desktop](../gui/README.md) and [ACP editors](acp.md): open sessions outside the terminal.

## Extend and evaluate Freehands

- [Code mode architecture](../code_modes/README.md): see how workers fit together and run [protocol benchmarks](../code_modes/README.md#protocol-benchmarks).
- [Pluggable code mode protocol](code-mode-protocol.md): register the Python example or implement a worker for another language.
- [Bazel builds and tests](../bazel/README.md) and [development workflow](getting-started.md#development). See the [UI source map](../src/bin/freehands/ui/README.md) for frontend code and the [Buildkite guide](../.buildkite/README.md) for maintainer CI.
- [Benchmark results](benchmarks.md): compare coding modes with Codex, [SQL on DABstep](benchmarks.md#dabstep), and [peering on vs off](benchmarks.md#peering-on-vs-off).
- [Harbor](../evals/README.md) and [PeerBench](../evals/peerbench/README.md): reproduce the analyses, run offline checks or plan live trials.
