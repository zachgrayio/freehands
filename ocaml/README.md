# Experimental OCaml notebook

The TUI and ACP default to OCaml. **One Freehands executable** supports both OCaml and Bash. The model sees only the selected tool. The notebook runs in a child of the same executable, not in Bash or the UI process. Like Bash, it can run arbitrary code as your user. It is **not a sandbox**.

## Build once

Install and initialize [opam](https://opam.ocaml.org/doc/Install.html) 2.x. Build natively from the repository root with a dedicated OCaml 5.3 switch. On Windows use Git Bash with Visual Studio C++ tools and Rust MSVC.

```bash
# macOS or Linux:
opam switch create freehands-ml ocaml-base-compiler.5.3.0
# Windows x64: use this instead of the line above:
# opam switch create freehands-ml ocaml-base-compiler.5.3.0 system-msvc

export OPAMSWITCH=freehands-ml
bash ocaml/setup.sh
```

The setup script downloads and pins dependencies **in the selected switch**. The published Shexp v0.17 release excludes Windows. We pin [this upstream revision](https://github.com/janestreet/shexp/tree/d7c292e917c1f4d9547d1d325684bb157a40325f) and patch its Windows C buffers, pipe EOF and executable lookup. We also remove one GCC-only attribute in Base and supply the missing unsupported-operation stub in Posixat. Opam's private Cygwin environment is build-time only.

## Build and run

```bash
opam exec -- cargo build --locked
opam exec -- cargo test --locked --test protocol --test acp notebook
./target/debug/freehands
./target/debug/freehands --tool bash
```

To install on PATH, use `opam exec -- cargo install --path . --locked`. Cargo compiles and links the bytecode runtime and embeds the module interfaces. No separate worker, `.cmi` directory or opam environment is needed to run it. External programs the agent uses, such as Git, must still be installed. On a toolchain upgrade, run `cargo clean -p freehands` before rebuilding.

## Select a tool

The CLI flag takes precedence over `FREEHANDS_TOOL`, then `"tool"` in `~/.freehands/config.json`, then the OCaml default. Selection applies to this launch, including resumed sessions. Set `FREEHANDS_TOOL=bash` or `"tool": "bash"` to opt out persistently. `--tool ocaml` overrides that setting. Experimental SELF continuation is not supported with OCaml.

The model submits one `eval` phrase ending in `;;` per cell. Calls execute in order even with `--parallel-reads`. For example, two separate calls can share a binding:

```ocaml
let files = capture (cmd "git" ["ls-files"] |- cmd "sort" []);;
String.length files;;
```

`stack` lists successful cells. `pop` restores earlier bindings, **not** file writes, mutations to existing objects or subprocess effects. Use `/undo` for workspace changes. A timeout, cancellation during evaluation, worker crash, workspace change or session restart discards the live notebook. Cells are never replayed. For explicit reuse, write OCaml source to `library_path` and submit `load_library ();;` in its own cell to define `Session`.

Run foreground work only. Freehands checks for surviving subprocesses at cell boundaries and resets the worker if it detects one. This does not prevent detached processes or background threads. The notebook currently targets Windows x64 and Linux; macOS has not been verified.
