# OCaml mode: Code Mode, Freehand style

Freehands gives the agent **one tool: `ocaml`**. The agent writes code in a
persistent notebook, runs programs with [Shexp](https://github.com/janestreet/shexp),
and decides what to return to the conversation.

The idea is similar to `code_mode`: let the agent write a program that combines
several operations instead of making a model round trip for each one. The
Freehand approach starts with a language and a few I/O primitives. There is no
catalogue of agent-specific tools to learn. If the agent needs a custom search,
editor or test reporter, it can write one and reuse it in the next cell.

The agent loop stays the same. Freehands sends the conversation to the model,
executes its tool calls and appends the results. The model decides what to do next.

## What changes in the prompt

The [notebook prompt](../src/agent/request/ocaml.txt) replaces the Bash tool
instructions. It explains which bindings persist and gives a short example of
keeping large results outside the conversation. It also makes the preference
for native OCaml explicit:

> Prefer native OCaml for file operations, text processing and computation.
> Invoke external programs directly with Shexp. Use a shell when you need shell syntax.

That's guidance, not a restriction. The agent can still invoke Bash. It doesn't
need Bash to call Git, run a compiler or connect programs in a pipeline.

The startup environment reports whether `.git` exists in the current directory
or an ancestor and which of a fixed set of commands are on `PATH`. This is a
snapshot, not a repository validity or tool version check. It runs no listed
commands and sends no PATH values. Harbor runs the same startup **inside**
the task container as the notebook user, not on the host.

On Unix, Freehands checks the user's Bash login profile once per process in the
home directory. Only `PATH`, `VIRTUAL_ENV`, `CONDA_PREFIX`, `PYTHONPATH`,
`JAVA_HOME` and `GOPATH` are picked up for notebook workers. No profile output
is added to the prompt. An existing virtualenv or Conda activation is preserved
instead. Set `FREEHANDS_NOTEBOOK_LOGIN=0` to use only the inherited environment.
Windows and failed or slow login probes also use the inherited environment.

## Keep the data, return the answer

Suppose the agent wants to compare the number of Rust files in two parts of
this repository. In one cell it can collect the paths and define a helper:

```ocaml
module Repo = struct
  let files = capture (cmd "git" ["ls-files"; "--"; "*.rs"]) |> Base.String.split_lines
  let count prefix = Base.List.count files ~f:(Base.String.is_prefix ~prefix)
end;;
```

Git runs once. The notebook reports the module's signature, not the list of
paths. A second cell can query that list:

```ocaml
Repo.count "src/session/", Repo.count "src/agent/";;
```

On the checkout used for this example, the entire result was:

```text
- : int * int = (38, 20)
```

Bash can also filter output. The difference is that `Repo.files` and `Repo.count`
remain available for follow-up questions without another Git call or a temporary
file. The list is a snapshot, so the agent should refresh it if tracked files change.

This can save input tokens by keeping raw data out of subsequent requests.
Reusing functions can also shorten later calls. For a one-off command, writing
OCaml may cost more tokens than Bash. The agent chooses how much to combine.

## What's in the notebook

The [prelude](../ocaml/prelude.ml) is already open. Its helpers are ordinary
OCaml functions, not additional model tools.

- `read`, `read_lines` and `write` handle files. `count_matches text ~pattern` counts
  non-overlapping literal matches. `replace_once text ~pattern ~with_` returns a new
  string only for a unique match, counting overlaps. For example, `count_matches`
  counts `aa` once in `aaa`, but `replace_once` rejects both possible starting
  positions as ambiguous. Neither helper accepts an empty pattern.
  Replacement errors show an escaped preview of up to 80 bytes of the pattern.
  For ambiguous matches, the first two positions are 1-based `line:byte` in the
  supplied text, which may differ from the file on disk after earlier edits.
- `run` streams program output and returns the exit code. `cmd`, `|-` and
  `capture` compose Shexp pipelines and collect stdout.
- `Base`, `Re` and `Json` (Yojson.Safe) support collections, regular expressions
  and JSON. Syntax extensions include `[%string]`, `[%sexp]` and `[%message]`.

The `ocaml` tool has four actions. `eval` runs one phrase ending in `;;`.
`stack` lists successful cells. A failed `eval` does not save new bindings,
including helpers defined before an exception in the same phrase. `pop` restores
previous bindings. Neither failure nor `pop` undoes mutations, file writes or
process effects. These three actions run in order, including when the model
submits several in one response.

### Batch file discovery

Use the standard `rg` CLI to locate files, then read the relevant ones:

```ocaml
run "rg" ["-n"; "-g"; "*.rs"; "RetryPolicy"; "src"; "tests"];;
read_many ["Cargo.toml"; "src/lib.rs"];;
```

`run`, `cmd`, `parallel`, `parallel_capture` and `spawn` prefer an installed
`rg`. If it's missing, they run `freehands rg` using the current
executable and the original arguments. That mode enters the linked
[ripgrep 16.0.0 CLI](https://github.com/zachgrayio/ripgrep/tree/1f73c48954304cbf09ccfddc145affa03bc81b40/crates/core) before agent startup.
It returns 0 for matches, 1 for no match and 2 for errors. No download,
executable extraction, symlink or PATH change is needed.

Bash mode and notebook helpers invoking `bash -c` or `bash -lc` define an
`rg` function if Bash can't find `rg` after startup. This works with quoting,
pipelines and redirection. It does not install a program for arbitrary scripts,
`command rg`, `xargs rg` or raw `Shexp_process.run` calls. Those still require
an executable on PATH. Like other commands, the fallback requires permission
to start the executable and read the files.

The older `search` helper remains available for saved cells. It runs [ripgrep](https://github.com/BurntSushi/ripgrep)'s `grep-regex`,
`grep-searcher` and `ignore` libraries inside the notebook. It uses Rust regex
syntax (not PCRE), printing `path:line:text` for up to 80 matching lines by
default across all paths. Up to eight threads search files, so file order can
vary. It honors ignore files even in source archives without `.git`, skips
hidden entries, symlinks, `target`, `node_modules` and `__pycache__` when
descending, and stops at binary data. This helper does not invoke the CLI.
`read_many` prints files in order with path headings. Both report missing paths
and continue. Neither needs external programs.

### Concurrent reads

For independent commands, batch argument lists in a single live `eval` cell:

```ocaml
let grep dir = ["git"; "grep"; "-n"; "Retry"; "--"; dir] in
parallel [grep "src"; grep "tests"];;
```

`parallel` prints numbered exit codes and combined stdout/stderr in input order.
`parallel_capture` takes the same lists and returns `(int * string) list` instead.
These helpers use Shexp directly, not a shell. They wait for each group of up to
eight commands before starting the next. A nonzero exit (including a search with
no matches) does not discard other results. Keep dependent commands sequential.

For separate OCaml phrases, the model can submit consecutive `inspect` calls in
one response. Each gets a fresh interpreter with the prelude, not the live
bindings. Its output returns in request order; it adds nothing to `stack`.
A timeout affects only that inspection. The next live cell waits for the
whole batch. The CLI defaults to four concurrent inspections; set
`--parallel-reads 1` to serialize them or `--parallel-reads N` to change the cap.

`inspect` rejects declared edits, but **read-only is a contract, not a sandbox**.
Workers share the filesystem. Use `eval` for edits and dependent operations.
Group small reads in one phrase to avoid process startup. For two independent
commands that use existing bindings, a live cell can also run both pipelines
and capture their output separately:

```ocaml
let stdout p = Sh.capture_unit [Sh.Std_io.Stdout] p in
Sh.eval (Sh.fork (stdout (cmd "git" ["--version"]))
                 (stdout (cmd "git" ["branch"; "--show-current"])));;
```

Resuming a session restores the conversation, not the live notebook. Freehands
does not replay old cells. The agent can save reusable source at `library_path`
and call `load_library ();;` to load it as `Session`. You can also start a
phrase with `load_library ();` and use `Session` in the following expression.
Environment changes made with `Unix.putenv` last only for the current cell.

### Managed jobs

In unpeered sessions (including `freehands exec` by default), a build or test
can overlap later notebook cells and model responses:

```ocaml
let tests = spawn "cargo" ["nt"; "--lib"];;
search "struct Worker" ["src"];;
await tests;;
```

`spawn` runs a program directly from the workspace with the startup toolchain
and null stdin. `poll tests` is true when finished. `await tests` prints a
bounded preview of combined stdout and stderr and returns the exit code
(124 on timeout). `cancel tests` stops the process group. Both consume the
handle. Collect or cancel all jobs before finishing. Up to eight handles can
be outstanding. The optional `spawn ~timeout_s:120` deadline runs even between
cells; a cell waiting in `await` still has its own timeout.

Call job helpers on the notebook evaluation thread, not a background thread.
Use only for commands without deliberate workspace edits. `spawn` is disabled
in `inspect`, in cells declaring edits and under peer reservations: no command
may continue writing after a reservation ends. Use `run` there. This is not a
sandbox. Only `spawn` marks a command as managed. After each cell the runner
stops leftover foreground helpers before releasing the workspace reservation.
If it cannot verify cleanup, it resets the notebook. It does not identify
background builds by executable name or runtime.

**Lifetime.** Start a build early and collect it before the final answer.
A job can span cells and model requests within one user turn. Popping a
binding does not cancel it. Turn completion, errors, Ctrl-C and notebook
reset stop outstanding jobs. Resume does not restore jobs. Even if the
command exits successfully, the runner stops remaining helpers before
returning its status. Do not use this API to start persistent services.

In chat, the first Ctrl+C interrupts the active turn and cancels its jobs.
Press Ctrl+C again to show the quit prompt, then once more to exit. At an
idle prompt, two presses quit. Each confirmation expires after three seconds.
Ctrl+Q quits directly. Foreground OCaml commands share the interpreter's
process wrapper; managed jobs have independent wrappers.

- **Windows:** launch suspended, assign to a kill-on-close Job Object, then
  resume. Termination stops the job and waits for its members to exit.
- **Linux and macOS:** a separate Rust supervisor watches a private pipe.
  Loss of the runner closes the pipe. Cancellation kills the command group;
  timeout sends TERM, allows 250 ms for exit by default (`FREEHANDS_JOB_GRACE_MS`, 0–3000), then forces cleanup.
  The supervisor keeps the leader unreaped until it signals the group.
  Linux requires subreaper support and `/proc/thread-self/children` to find
  and reap adopted descendants, including those that changed sessions.
  macOS waits for the process group to drain but cannot guarantee cleanup
  of processes that deliberately leave the group.

**Accounting.** `/subprocesses` lists each managed job separately from its
cell. Live CPU and resident memory are samples, not totals. Short commands
can finish before a sample. Completed jobs also record CPU seconds and a
native high-water mark in `notebook_job` events in `events.jsonl`: Windows
reports peak job commit; Unix reports maximum child RSS, not the sum of
concurrent resident sets. These metrics are not interchangeable. An abrupt
runner death can prevent the final event from being written.

## Try it

```bash
freehands                # OCaml by default
freehands --tool ocaml   # Override a configured Bash default
freehands --tool bash    # Use Bash for this launch instead
```

Both modes use the [same executable](../ocaml/README.md) and the same
[peer coordination](peering.md). **Code runs as your user, without a sandbox.**
