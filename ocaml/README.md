# Experimental OCaml notebook

Bash is still the default. The `ocaml` Cargo feature builds **one Freehands executable** with both runtimes. The model sees only the selected tool. The notebook runs in a child of the same executable, not in Bash or the UI process. Like Bash, it can run arbitrary code as your user. It is **not a sandbox**.

## Build once

Use an initialized opam 2.x installation with a dedicated OCaml 5.3 switch. The feature requires a native build; ordinary `cargo build` needs no OCaml tools. Run these commands from the repository root.

### Windows x64 (Git Bash, Visual Studio C++ tools, Rust MSVC)

```bash
opam switch create freehands-ml ocaml-base-compiler.5.3.0 system-msvc
export OPAMSWITCH=freehands-ml
bash ocaml/setup-windows.sh
```

The setup script downloads and pins dependencies **in the selected switch**. The published Shexp v0.17 release excludes Windows. We pin [this upstream revision](https://github.com/janestreet/shexp/tree/d7c292e917c1f4d9547d1d325684bb157a40325f) and patch its Windows C buffers, pipe EOF and executable lookup. We also remove one GCC-only attribute in Base and supply the missing unsupported-operation stub in Posixat. Opam's private Cygwin environment is build-time only.

### Linux

```bash
opam switch create freehands-ml ocaml-base-compiler.5.3.0
export OPAMSWITCH=freehands-ml
opam pin add shexp https://github.com/janestreet/shexp/archive/d7c292e917c1f4d9547d1d325684bb157a40325f.tar.gz --no-action
opam install ocamlfind shexp base yojson ppx_let ppx_string ppx_sexp_conv
```

### Both platforms

```bash
opam exec -- cargo build --locked --features ocaml
opam exec -- cargo test --locked --features ocaml --test protocol --test acp notebook
./target/debug/freehands --tool ocaml
```

To install on PATH, use `opam exec -- cargo install --path . --locked --features ocaml`. Cargo compiles and links the bytecode runtime and embeds the module interfaces. No separate worker, `.cmi` directory or opam environment is needed to run it. External programs the agent uses, such as Git, must still be installed. On a toolchain upgrade, run `cargo clean -p freehands` before rebuilding.

## Select a tool

`--tool bash|ocaml` overrides `FREEHANDS_TOOL`, then `"tool": "ocaml"` in `~/.freehands/config.json`, then the Bash default. Selection applies to this launch, including resumed sessions. A Bash-only build rejects OCaml explicitly. Experimental SELF continuation is not supported with OCaml.

The model submits one `eval` phrase ending in `;;` per cell. Calls execute in order even with `--parallel-reads`. For example, two separate calls can share a binding:

```ocaml
let files = capture (cmd "git" ["ls-files"] |- cmd "sort" []);;
String.length files;;
```

`stack` lists successful cells. `pop` restores earlier bindings, **not** file writes, mutations to existing objects or subprocess effects. Use `/undo` for workspace changes. A timeout, cancellation during evaluation, worker crash, workspace change or session restart discards the live notebook. Cells are never replayed. For explicit reuse, write OCaml source to `library_path` and submit `load_library ();;` in its own cell to define `Session`.

Run foreground work only. Freehands checks for surviving subprocesses at cell boundaries and resets the worker if it detects one. This does not prevent detached processes or background threads. The notebook currently targets Windows x64 and Linux; macOS has not been verified.
