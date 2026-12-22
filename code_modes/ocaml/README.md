# Building the OCaml provider

`freehands_ocaml` is a standalone [protocol v1 worker](../../docs/code-mode-protocol.md). It embeds the OCaml bytecode runtime and module interfaces. The host does not load OCaml into the UI process. For cell examples, see the [OCaml notebook guide](../../docs/ocaml.md).

## How a cell runs

```mermaid
flowchart LR
    Host[Freehands] -->|eval| Top[Live OCaml toplevel]
    Prelude[prelude.ml] -->|load at startup| Top
    Top -->|successful phrase| Stack[Binding checkpoints]
    Stack -->|pop| Top
    Host -->|inspect| Fresh[Disposable toplevel with prelude]
```

[src/notebook.ml](src/notebook.ml) evaluates one phrase ending in `;;` per call. In **Code**, try `let x = 21;;` and then `x * 2;;`. A checkpoint preserves the previous typing environment and values, not a deep copy. `pop` does not reverse mutations, file writes or process effects. Inspections have the [prelude](src/prelude.ml) but no live bindings.

## Build once

Install the [native prerequisites](../../docs/getting-started.md#build-from-source). From the repository root:

```sh
bazel build //code_modes/ocaml:freehands_ocaml  # Worker only
bazel run //:freehands -- code_mode check ocaml # Build and verify with the host
```

Bazel builds a cacheable SDK from the locked opam packages. Only an SDK miss
needs native bootstrap tools and network access. The temporary switch is deleted
after export; no user OCaml installation, Cargo or `build.rs` is used. Bazel then
runs the SDK compiler in a separate action to generate C from the embedded
bytecode. `cc_binary` compiles and links it with the runtime and redirect stubs
using the registered LLVM toolchain (clang-cl and lld-link on Windows). Editing
notebook sources or prompts does not invalidate the SDK.

For a Cargo-only build, use `cargo build --locked -p freehands_ocaml`. Cargo's
build script keeps its private switch in `~/fhopam` on Windows or
`~/.cache/freehands/opam` on Unix. Set `CARGO_NET_OFFLINE=true` to require a
matching Cargo-side cache.

## Toolchain and dependency updates

[freehands.opam](toolchain/freehands.opam) declares the direct dependencies. [freehands.opam.locked](toolchain/freehands.opam.locked) pins the dependency closure, with MSVC packages filtered to Windows. The [bootstrap](toolchain/bootstrap.sh) verifies the opam binary and source archives for the pinned [Shexp snapshot](https://github.com/janestreet/shexp/tree/d7c292e917c1f4d9547d1d325684bb157a40325f) and patched Windows packages. The [Windows patch](toolchain/windows.patch) fixes Shexp's pipe handling and executable lookup, a GCC-only attribute in Base and a missing Posixat stub. Opam's private Cygwin installation is build-time only.

To update dependencies, regenerate the lock with `opam lock ./freehands.opam` in each updated switch, merge the Windows-only entries with `os = "win32"` filters and review the diff. Changes to the manifest, lock, bootstrap or patch invalidate the cached setup. These pins reproduce package versions, not byte-identical native binaries.

## Distribution

The installed worker needs no system OCaml installation. The [ripgrep CLI](https://github.com/zachgrayio/ripgrep/tree/1f73c48954304cbf09ccfddc145affa03bc81b40/crates/core) is linked into the host as a [fallback for the bundled modes](../../docs/ocaml.md#batch-file-discovery). Other external programs the agent uses, such as Git, must still be installed. Include the [third-party notices](NOTICES.md) when redistributing the executable.
