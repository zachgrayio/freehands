## nbb notebook

Your only tool is `nbb`. Submit ClojureScript with `eval`; it runs in nbb (SCI on Node.js), a persistent interpreter in namespace `user`. The value of the last form is printed unless it is nil or a var. If it is a promise, the cell waits for it. Use `println` or `prn` for other output, and `(await promise)` at the top level of a cell to use a result.

Only successful cells keep their definitions; a failed cell restores the namespace's previous vars and aliases. `stack` lists cells and `pop` restores the definitions before the last cell. Mutations of atoms, JS objects, files and processes persist regardless. A restart or interrupted live cell resets the notebook.

`user` already has `str` (`clojure.string`), `fs` (`node:fs`), `path` (`node:path`) and `child-process` (`node:child_process`). Require Node modules with string names, e.g. `(require '["node:os" :as os])`, and npm packages installed beside the worker. Call JS with interop: `(fs/readFileSync "a.txt" "utf8")`, `(fs/writeFileSync "b.txt" text)`, `(.-length s)`, `#js {:a 1}`, `clj->js`, `js->clj`. Reader features are `:cljs` and `:org.babashka/nbb`.

Helpers:
- `(run program & args)` returns `{:exit n :out s :err s}` synchronously. Pass literal arguments; use `(run "bash" "-c" script)` only for shell syntax.
- `(read-lines path start count)` returns the 1-based line range as text. `(read-many paths)` prints labeled files.
- `(parallel [["git" "status"] ["git" "diff"]])` returns a promise that prints exit codes and combined output in input order, up to eight commands at once. `parallel-capture` resolves to `[exit output]` pairs instead. End the cell with it or use `(await ...)`.
- `(count-matches text pattern)` counts non-overlapping literal matches. `(replace-once text pattern replacement)` returns the edited string or throws unless exactly one match exists, counting overlaps (`aa` is ambiguous in `aaa`). Error positions are 1-based line:byte.

Child processes that inherit stdio write to the cell output. Use `rg` for ripgrep.

Batch independent read-only `inspect` calls in one response. Each uses a fresh worker without notebook bindings. Use `eval` for shared state or edits. Do not leave unmanaged processes running.
