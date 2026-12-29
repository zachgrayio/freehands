# OCaml notebook

The OCaml [code mode](code-modes.md) lets you and the agent keep data in memory and send only the result to the model. **Code runs as your user without a sandbox.**

## Keep the data, return the answer

Start `freehands --tool ocaml` in the Freehands checkout. In **Code**, run each block as a separate cell while the agent is idle. This module collects tracked Rust files and defines a helper to count them by directory:

```ocaml
module Repo = struct
  let files = capture (cmd "git" ["ls-files"; "--"; "*.rs"]) |> Base.String.split_lines
  let count prefix = Base.List.count files ~f:(Base.String.is_prefix ~prefix)
end;;
```

Git runs once. The notebook reports the module's signature, not the list of paths. A second cell can query that list:

```ocaml
Repo.count "", Repo.count "src/session/", Repo.count "src/agent/";;
```

Reuse `Repo.count` for other directories without another Git call. Rerun the first cell if the tracked files change.

## What's in the notebook

The [prelude](../code_modes/ocaml/src/prelude.ml) is open by default. Its helpers are ordinary OCaml functions, not separate model tools:

- **Files and edits:** `read`, `read_lines`, `read_many` and `write` handle files. `count_matches text ~pattern` counts non-overlapping literal matches; `replace_once text ~pattern ~with_` requires a unique match (counting overlaps) and rejects empty or ambiguous patterns.
- **Processes:** `run` streams output and returns the exit code; `cmd`, `|-` and `capture` compose [Shexp](https://github.com/janestreet/shexp) pipelines and collect stdout.
- **Libraries and PPXs:** `Base`, `Re` and `Json` (`Yojson.Safe`), plus `let%bind`, `[%string]`, `[%sexp]`, `[%message]`, `[%compare: ...]`, `[%equal: ...]` and `[@@deriving sexp, compare, equal]`.

The agent uses `eval` to run one phrase ending in `;;`, `stack` to list successful cells, `pop` to restore previous bindings, and `inspect` for [independent reads](#concurrent-reads). A failed `eval` does not save new bindings. Neither failure nor `pop` undoes mutations, file writes or process effects. `eval`, `stack` and `pop` execute in order.

### Batch file discovery

Use `rg` to locate files, then read the relevant ones in one cell:

```ocaml
let () = ignore (run "rg" ["-nF"; "ToolMode"; "src/shell"])
let () = read_many ["Cargo.toml"; "src/lib.rs"];;
```

`run`, `cmd`, `parallel`, `parallel_capture` and `spawn` prefer an installed `rg` and default to `--no-require-git` so `.gitignore` works in exported trees (pass `--no-ignore` to include ignored files). If `rg` is missing, they fall back to the embedded `freehands rg` (linked [ripgrep 16.0.0](https://github.com/zachgrayio/ripgrep/tree/1f73c48954304cbf09ccfddc145affa03bc81b40/crates/core)) with no PATH changes or downloads. Bash mode and `bash -c`/`bash -lc` calls also define an `rg` shell function when none exists, though arbitrary scripts or `command rg` still require an `rg` executable on `PATH`.

`read_many` prints files in order with path headings and continues past missing files.

### Concurrent reads

Batch independent commands in a single live `eval` cell:

```ocaml
let grep dir = ["git"; "grep"; "-n"; "Retry"; "--"; dir] in
parallel [grep "src"; grep "tests"];;
```

`parallel` prints numbered exit codes and combined stdout/stderr in input order; `parallel_capture` returns `(int * string) list`. Both invoke Shexp directly (not a shell) in batches of up to eight commands and keep going on nonzero exits. Keep dependent commands sequential.

For separate phrases, the model can submit consecutive `inspect` calls in one response. Each runs in a fresh interpreter with the prelude (without live bindings), returns output in request order, and adds nothing to `stack`. The CLI defaults to four concurrent inspections (`--parallel-reads N` changes the cap; `1` serializes them). `inspect` rejects declared edits, but **read-only is a contract, not a sandbox**.

To run two independent pipelines in one live cell using existing bindings:

```ocaml
let stdout p = Sh.capture_unit [Sh.Std_io.Stdout] p in
Sh.eval (Sh.fork (stdout (cmd "git" ["--version"]))
                 (stdout (cmd "git" ["branch"; "--show-current"])));;
```

### Reuse source after a restart

Resuming a session restores the conversation, not the live notebook. The agent can save reusable code at `library_path` and call `load_library ();;` to load it as `Session`. Environment changes via `Unix.putenv` last only for the current cell.

## Managed jobs

In unpeered sessions (including `freehands exec` by default), a build or test can overlap later cells and model responses within the same turn. Interactive sessions join peering by default, so use `run` rather than `spawn` there.

```ocaml
let tests = spawn "cargo" ["test"; "--lib"];;
run "rg" ["-nF"; "struct Worker"; "src"];;
await tests;;
```

- `spawn` runs a program directly from the workspace with null stdin and optional `~timeout_s:120` (default). Up to eight jobs may be outstanding.
- `poll tests` checks completion without blocking. `await tests` prints a bounded preview of combined output and returns the exit code (`124` on timeout); `cancel tests` stops the process group. Both consume the handle.
- `spawn` is disabled in `inspect`, in cells declaring edits, and under peer reservations (a job must not outlive a reservation). Call job helpers on the main evaluation thread only.
- Jobs live at most one user turn—not persistent services. Popping a binding does not cancel a job, while turn completion, errors, Ctrl-C, or notebook reset stop all outstanding jobs and clean up child process groups (via Job Objects on Windows and a dedicated supervisor on Linux/macOS). Resume does not restore jobs.
- `/subprocesses` shows active jobs with sampled CPU and memory usage; completed jobs also record summary metrics in `events.jsonl`.

## Startup environment

At startup, Freehands reports whether `.git` exists in the current directory or an ancestor and which of a fixed set of commands are on `PATH` (without running them or sending `PATH` values).

On Unix, Freehands probes the user's Bash login profile once per process to inherit `PATH`, `VIRTUAL_ENV`, `CONDA_PREFIX`, `PYTHONPATH`, `JAVA_HOME` and `GOPATH` for notebook workers (preserving any existing virtualenv or Conda activation). Set `FREEHANDS_NOTEBOOK_LOGIN=0` to use only the inherited environment. This also runs Bash cells with `bash -c` rather than `bash -lc`, avoiding profile startup on every command. Non-interactive Bash still honors `BASH_ENV`. Windows always uses the inherited environment.

See the [notebook prompt](../code_modes/ocaml/prompt.txt) for the agent's instructions and the [provider build guide](../code_modes/ocaml/README.md) for the pinned toolchain.
