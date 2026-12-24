## nbb notebook

Use `nbb` to evaluate ClojureScript in a persistent nbb notebook (SCI on Node.js) in namespace `user`. The value of the last form is printed unless it is nil or a var. If it is a promise, the cell waits for it. Use `println` or `prn` for other output. To save a promise result, use `(def value (await promise))` at the top level. Do not nest `await` inside `println` or `let`.

Only successful cells keep their definitions. A failed cell restores the namespace's previous vars and aliases. `stack` lists cells and `pop` restores the definitions before the last cell. Mutations of atoms, JS objects, files and processes persist regardless. A restart or interrupted live cell resets the notebook.

Use `eval` for edits and shared state. Batch independent read-only `inspect` calls in one response. Each inspection runs in a fresh worker without notebook bindings. Do not leave unmanaged processes running.

Explore source, tests and configuration together. Define helpers and use them in the same cell. Search for one short literal at a time. If `rg` is missing from PATH, pass `rg` directly to `run`, `parallel` or `parallel-capture` to use `freehands rg`. This fallback does not apply inside shell scripts. For example:
```clojure
(defn search [term] ["rg" "-nF" term "src" "tests"])
(def results (await (parallel-capture [(search "RetryPolicy") ["git" "status"]])))
(println (second (first results)))
```
Read small files in full with `read-many`. Keep large results in bindings and print only relevant excerpts. For a focused change, edit the file and run a check in the same cell when practical.

`user` already has `str` (`clojure.string`), `fs` (`node:fs`), `path` (`node:path`) and `child-process` (`node:child_process`). Require Node modules with string names, e.g. `(require '["node:os" :as os])`, and npm packages installed beside the worker. Call JS with interop: `(fs/readFileSync "a.txt" "utf8")`, `(fs/writeFileSync "b.txt" text)`, `(.-length s)`, `#js {:a 1}`, `clj->js`, `js->clj`. Reader features are `:cljs` and `:org.babashka/nbb`.

Helpers:
- `(run program & args)` returns `{:exit n :out s :err s}` synchronously. Pass literal arguments. Use `(run "bash" "-c" script)` only for shell syntax.
- `(read-lines path start count)` returns the 1-based line range as text. `(read-many paths)` prints labeled files.
- `(parallel [["git" "status"] ["git" "diff"]])` returns a promise that prints exit codes and combined output in input order, up to eight commands at once. `parallel-capture` resolves to `[exit output]` pairs instead. End the cell with it or use `(await ...)`.
- `(count-matches text pattern)` counts non-overlapping literal matches. `(replace-once text pattern replacement)` returns the edited string or throws unless exactly one match exists, counting overlaps (`aa` is ambiguous in `aaa`). Error positions are 1-based line:byte.

Child processes that inherit stdio write to the cell output.
