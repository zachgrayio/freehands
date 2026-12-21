# Experimental OCaml notebook

The TUI and ACP default to OCaml. **One Freehands executable** supports both OCaml and Bash. The model sees only the selected tool. The notebook runs in a child of the same executable, not in Bash or the UI process. Like Bash, it can run arbitrary code as your user. It is **not a sandbox**.

## Build once

Run from the repository root. No opam installation, shell activation or Cargo feature is needed.

```bash
cargo run --release -- -c        # Continue the last session
cargo install --path . --locked  # Or install once for use anywhere
```

Build natively with Rust, Git, Bash, curl and a C/C++ toolchain. On Windows x64 use Git for Windows and Visual Studio C++ tools with Rust MSVC. PowerShell works directly. On Linux install `make`, `patch`, `unzip`, `bubblewrap` and `rsync`.

Cargo prepares a private OCaml 5.3.0 switch on the first build. It ignores any OCaml installation on `PATH`. The first build needs network access and can take several minutes. The cache lives in `~/fhopam` on Windows and `~/.cache/freehands/opam` on Unix. No shell configuration changes are needed. Set `CARGO_NET_OFFLINE=true` to require a matching cache.

[freehands.opam](freehands.opam) declares the direct dependencies. [freehands.opam.locked](freehands.opam.locked) pins the dependency closure, with MSVC packages filtered to Windows. The [bootstrap](bootstrap.sh) verifies the opam binary and source archives for the pinned [Shexp snapshot](https://github.com/janestreet/shexp/tree/d7c292e917c1f4d9547d1d325684bb157a40325f) and patched Windows packages. The [Windows patch](windows.patch) fixes Shexp's pipe handling and executable lookup, a GCC-only attribute in Base and a missing Posixat stub. Opam's private Cygwin installation is build-time only.

To update dependencies, regenerate the lock with `opam lock ./freehands.opam` in each updated switch, merge the Windows-only entries with `os = "win32"` filters and review the diff. Changes to the manifest, lock, bootstrap or patch invalidate the cached setup. These pins reproduce package versions, not byte-identical native binaries.

Cargo links the bytecode runtime and embeds the module interfaces. The executable needs no separate worker or OCaml installation. The [ripgrep CLI](https://github.com/zachgrayio/ripgrep/tree/1f73c48954304cbf09ccfddc145affa03bc81b40/crates/core) is linked into the same binary as a [fallback for Bash, OCaml and Starlark](../docs/ocaml_mode.md#batch-file-discovery). Other external programs the agent uses, such as Git, must still be installed. Include the [third-party notices](NOTICES.md) when redistributing the executable.

## Select a tool

The CLI flag takes precedence over `FREEHANDS_TOOL`, then `"tool"` in `~/.freehands/config.json`, then the OCaml default. Selection applies to this launch, including resumed sessions. Set `FREEHANDS_TOOL=bash` or `"tool": "bash"` to opt out persistently. `--tool ocaml` overrides that setting. Experimental SELF continuation is not supported with OCaml.

The model submits one `eval` phrase ending in `;;` per cell. Live cells execute in order. Independent read-only `inspect` calls can overlap in disposable workers (see [concurrent reads](../docs/ocaml_mode.md#concurrent-reads)). For example, two separate calls can share a binding:

```ocaml
module Data = struct
  let files = capture (cmd "git" ["ls-files"] |- cmd "sort" [])
end;;
let rust = Re.Perl.compile_pat {|\.rs$|} in
let count = Base.List.count (Base.String.split_lines Data.files) ~f:(Re.execp rust) in
Sexp.to_string_hum [%message "Rust files" (count : int)];;
```

The first cell prints the module signature, not the file list. Cells support `Base`, `Re`, `Json` (Yojson.Safe), `Sexp` (Sexplib0.Sexp), `let%bind`, `[%string ...]`, `[%sexp ...]`, `[%message ...]`, `[%compare: ...]`, `[%equal: ...]` and `[@@deriving sexp, compare, equal]`.

`stack` lists successful cells. `pop` restores earlier bindings, **not** file writes, mutations to existing objects or subprocess effects. Use `/undo` for workspace changes. A timeout, cancellation during evaluation, worker crash, workspace change or session restart discards the live notebook. Cells are never replayed. For explicit reuse, write OCaml source to `library_path` and submit `load_library ();;` in its own cell to define `Session`.

Use `spawn` for [managed builds and tests](../docs/ocaml_mode.md#managed-jobs) in unpeered sessions. Other subprocesses must finish within the cell. Freehands checks the worker for surviving subprocesses at cell boundaries and resets it if it detects one. This does not prevent detached processes or background threads. CI exercises the notebook on Windows x64, Linux and macOS.
