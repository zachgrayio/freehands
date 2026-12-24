# Code modes

Documentation lives in [docs/code-modes.md](../docs/code-modes.md) (usage, Auto mode, persistent notebooks and settings) and [docs/code-mode-protocol.md](../docs/code-mode-protocol.md) (architecture, `plugin.toml`, wire protocol v1 and protocol benchmarks).

See [Install a code mode provider](../README.md#install-a-code-mode-provider) for drop-in discovery, external directories, optional mise installation, and how to enable or remove a provider.

## Directory layout

- **Bundled persistent modes (`persistent = true`):** [ocaml/](ocaml/README.md), [starlark/](starlark/README.md), [javascript/](javascript/README.md), [cpp/](cpp/README.md), [sql/](sql/README.md)
- **Bundled stateless mode:** [bash/](bash/README.md)
- **Optional via mise:** [Babashka](examples/babashka/README.md) (Clojure) and [nbb](examples/nbb/README.md) (ClojureScript). Both support inspection, stack and pop.
- **Protocol crate & example:** [protocol/](protocol/src/lib.rs) (Rust wire types), [examples/python/](examples/python/README.md) (third-party provider template)
