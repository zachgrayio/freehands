# Experimental OCaml notebook

The TUI and ACP default to OCaml. **One Freehands executable** supports both OCaml and Bash. The model sees only the selected tool. The notebook runs in a child of the same executable, not in Bash or the UI process. Like Bash, it can run arbitrary code as your user. It is **not a sandbox**.

## Build once

Run from the repository root. No opam installation, shell activation or Cargo feature is needed.

```bash
cargo run --release -- -c        # Continue the last session
cargo install --path . --locked  # Or install once for use anywhere
```

Build natively with Rust, Git, Bash, curl and a C/C++ toolchain. On Windows x64 use Git for Windows and Visual Studio C++ tools with Rust MSVC. PowerShell works directly. On Linux install `make`, `patch`, `unzip`, `bubblewrap` and `rsync`.

If OCaml 5.3 and the libraries are already available, Cargo uses them. Otherwise `build.rs` invokes `bootstrap.sh` to download a checksum-verified opam binary, build the compiler and install notebook dependencies. The first build requires network access and may take several minutes. It caches tools under `~/fhopam` on Windows or `~/.cache/freehands/opam` on Unix, without changing shell startup files or selecting a global switch. Set `CARGO_NET_OFFLINE=true` to require an already prepared cache.

We pin [Shexp](https://github.com/janestreet/shexp/tree/d7c292e917c1f4d9547d1d325684bb157a40325f) and patch its Windows C buffers, pipe EOF and executable lookup. We also remove a GCC-only attribute in Base and add the missing Windows stub in Posixat. Opam's private Cygwin environment is build-time only.

Cargo links the bytecode runtime and embeds the module interfaces. The executable needs no separate worker or OCaml installation. External programs the agent uses, such as Git, must still be installed.

## Select a tool

The CLI flag takes precedence over `FREEHANDS_TOOL`, then `"tool"` in `~/.freehands/config.json`, then the OCaml default. Selection applies to this launch, including resumed sessions. Set `FREEHANDS_TOOL=bash` or `"tool": "bash"` to opt out persistently. `--tool ocaml` overrides that setting. Experimental SELF continuation is not supported with OCaml.

The model submits one `eval` phrase ending in `;;` per cell. Calls execute in order even with `--parallel-reads`. For example, two separate calls can share a binding:

```ocaml
let files = capture (cmd "git" ["ls-files"] |- cmd "sort" []);;
String.length files;;
```

`stack` lists successful cells. `pop` restores earlier bindings, **not** file writes, mutations to existing objects or subprocess effects. Use `/undo` for workspace changes. A timeout, cancellation during evaluation, worker crash, workspace change or session restart discards the live notebook. Cells are never replayed. For explicit reuse, write OCaml source to `library_path` and submit `load_library ();;` in its own cell to define `Session`.

Run foreground work only. Freehands checks for surviving subprocesses at cell boundaries and resets the worker if it detects one. This does not prevent detached processes or background threads. CI exercises the notebook on Windows x64, Linux and macOS.
