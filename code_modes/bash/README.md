# Bash code mode

Run `bazel run //:freehands -- --tool bash` from the repository root, or switch with `/code bash` between turns.

```mermaid
flowchart LR
    Host[Freehands] -->|eval or inspect| Worker[freehands_bash]
    Worker -->|one script| Shell[Fresh Bash process]
    Shell -->|stdout and stderr| File[Cell output file]
    Shell -->|exit status| Worker
    Worker -->|framed reply| Host
```

Every call gets a **new shell**. Keep dependent commands together: `cd`, variables and functions do not carry over. Use `eval` for writes and builds; group independent read-only `inspect` calls to let the host run them concurrently. There is no binding history or `pop`.

[main.rs](src/main.rs) prepends the [ripgrep fallback](../protocol/rg.bash) and runs Bash noninteractively. [launcher.rs](src/launcher.rs) handles Git Bash on Windows. Set `FREEHANDS_BASH` to an explicit executable to override discovery.

The [manifest](plugin.toml) allows the host to retain the supervisor for eligible unpeered `eval` calls until turn end. That can keep a redirected background process alive, not shell state. Peered calls and inspections drain children before returning. See the [protocol](../../docs/code-mode-protocol.md) for lifecycle details.

Check the launcher with `bazel test //code_modes/bash:freehands_bash_test`.
