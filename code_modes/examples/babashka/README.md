# Babashka (Clojure) example worker

A third-party [protocol example](../../../docs/code-mode-protocol.md) that runs Clojure in a persistent [Babashka](https://babashka.org) interpreter. It needs no Freehands package and no JVM, only `bb` 1.x on macOS or Linux.

```mermaid
flowchart LR
    Host[Freehands] -->|framed JSON on fds 3/4| Worker[worker.clj]
    Worker -->|check| Edamame[Parse with edamame, no eval]
    Worker -->|eval / inspect| User[Namespace user]
    User -->|*out* and *err*| File[Cell output file]
    Worker -->|status, depth, bindings| Host
```

## Install

```sh
cp -R code_modes/examples/babashka ~/.freehands/plugins/babashka   # any trusted directory
# Set the path after `exec` in plugin.toml to your bb, e.g. $(which bb)
freehands code_mode add babashka ~/.freehands/plugins/babashka
freehands code_mode check babashka
freehands --tool babashka
```

`command` is `/bin/sh` because Freehands does not search `PATH`. The shell moves the control pipes to fds 3 and 4 and replaces stdin and stdout with `/dev/null` before it execs `bb`. Processes started by Java never inherit descriptors above 2, so cell programs cannot corrupt the protocol stream.

## Behaviour

- Cells are read form by form in namespace `user` (`:bb`/`:clj` reader conditionals). The last non-nil value is printed with `prn`.
- **Bindings, stack and pop:** each successful cell records a checkpoint of `user`'s mappings, var roots and aliases. A failed cell restores it, and `pop` restores the checkpoint from before the last cell. State inside atoms and other namespaces, files and processes is not rolled back.
- **Inspect:** independent read-only cells run in fresh workers.
- **Draft checks:** parsed with the bundled `edamame` reader. Only the first syntax error is reported.
- **Helpers:** `run`, `read-lines`, `read-many`, `parallel`, `parallel-capture`, `count-matches` and `replace-once` match the bundled modes. `babashka.process/shell` writes to the cell output, and per-call `env` applies to child processes, since the JVM cannot change its own environment.

Not implemented: managed jobs and Windows support (the launcher needs `/bin/sh`). ClojureScript via `nbb` could reuse this protocol code with a Node framing layer but is not included. Workers are unsandboxed; only run trusted code.
