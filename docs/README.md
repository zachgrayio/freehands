# Freehands documentation

Start with [Getting started](getting-started.md) to install Freehands, sign in and open a project. Tools run with your permissions, without a sandbox or confirmation.

## Work with the agent

- [Collaborative notebooks](collaborative-notebooks.md): choose a code mode, follow the agent's work and run your own cells. See [OCaml](ocaml.md) for the default interpreter or [SQL (DuckDB)](../code_modes/sql/README.md) for data analysis.
- [Working context](getting-started.md#shared-context): review and remove items from the model's next request without changing chat history. See [model settings](models.md) for reasoning effort and context budgets.
- [Peering](peering.md): coordinate overlapping edits in one checkout and understand how Freehands detects stale writes.
- [Claude via CLIProxyAPI](cliproxyapi-setup.md): use Claude models with an Anthropic API key.
- [Desktop](../gui/README.md) and [ACP editors](acp.md): open sessions outside the terminal.

## Extend and evaluate Freehands

- [Code mode architecture](../code_modes/README.md): see how workers fit together and compare [Windows protocol timings](../code_modes/README.md#windows).
- [Pluggable code mode protocol](code-mode-protocol.md): register the Python example or implement a worker for another language.
- [Bazel builds and tests](../bazel/README.md) and [development workflow](getting-started.md#development). See the [UI source map](../src/bin/freehands/ui/README.md) and [Buildkite guide](../.buildkite/README.md) for contributor workflows.
- [Benchmark results](benchmarks.md): compare coding modes with Codex and [SQL with Freehand and Codex](benchmarks.md#dabstep). The [peering on/off study](peering.md#peering-benchmark) uses a separate control.
- [Harbor](../evals/README.md) and [PeerBench](../evals/peerbench/README.md): reproduce the analyses, run offline checks or plan live trials.
