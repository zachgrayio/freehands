# Python example worker

This is a minimal third-party [protocol example](../../../docs/code-mode-protocol.md), not a bundled Python distribution. Follow the linked registration instructions to set the interpreter path and install the [manifest](plugin.toml).

```mermaid
flowchart LR
    Host[Freehands] -->|framed JSON| Worker[worker.py]
    Worker -->|check| Compile[Compile without executing]
    Worker -->|eval| Namespace[Execute in shared namespace]
    Namespace -->|stdout and stderr| File[Cell output file]
    Worker -->|status and binding previews| Host
```

[worker.py](worker.py) keeps the control pipes separate from program output. Try `x = 21` followed by `print(x * 2)`. A failed cell can still mutate the namespace. The example does not implement inspection, rollback or managed jobs. Only run trusted code.
