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

- `read`, `read_lines` and `write` handle files.
- `run` streams program output and returns the exit code. `cmd`, `|-` and
  `capture` compose Shexp pipelines and collect stdout.
- `Base`, `Re` and `Json` (Yojson.Safe) support collections, regular expressions
  and JSON. Syntax extensions include `[%string]`, `[%sexp]` and `[%message]`.

The `ocaml` tool has four actions. `eval` runs one phrase ending in `;;`.
`stack` lists cells. `pop` restores previous bindings without undoing mutations,
file writes or process effects. These three actions run in order, including when the
model submits several in one response.

### Batch file discovery

Use one live cell to search implementation and tests and read small files:

```ocaml
search ~limit:20 "Retry|Backoff" ["src"; "tests"]; read_many ["Cargo.toml"; "src/lib.rs"];;
```

`search` runs [ripgrep](https://github.com/BurntSushi/ripgrep)'s `grep-regex`,
`grep-searcher` and `ignore` libraries inside the notebook. It uses Rust regex
syntax (not PCRE), printing `path:line:text` for up to 80 matching lines by
default across all paths. Up to eight threads search files, so file order can
vary. It honors ignore files even in source archives without `.git`, skips
hidden entries, symlinks, `target`, `node_modules` and `__pycache__` when
descending, and stops at binary data. No `rg` executable is needed or installed.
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
and call `load_library ();;` to load it as `Session`.

## Try it

```bash
freehands                # OCaml by default
freehands --tool ocaml   # Override a configured Bash default
freehands --tool bash    # Use Bash for this launch instead
```

Both modes use the [same executable](../ocaml/README.md) and the same
[peer coordination](peering.md). **Code runs as your user, without a sandbox.**
