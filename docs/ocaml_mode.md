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

### Concurrent reads

For separate searches, the model can submit consecutive `inspect` calls in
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
