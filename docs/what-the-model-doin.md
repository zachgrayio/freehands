# What the model kept in its notebook

The clearest sign of notebook reuse is a later cell that could not run in a fresh interpreter. Across five [code modes](code-modes.md), the model kept both **tools** it could call again and **results** it could ask new questions about.

## Keep the evidence, print the difference

On SymPy #14248, the model needed to know which test failures its patch introduced. In Starlark it built the answer over three cells. These excerpts omit unrelated statements and use the turn numbers from the saved outputs.

```python
# t015: Show a short preview but return the full log to the notebook.
def summary(job):
    status, out = wait(job)
    print(status, out[-(5500 if status else 400):])
    return out

unit_out = summary(unit)
doc_out = summary(doc)
```

```python
# t016: Define a comparison key after seeing the failures.
def failures(out):
    return [l.strip('_ ') for l in out.splitlines()
            if (l.startswith('_') and 'sympy' in l) or 'Error:' in l]

print(failures(unit_out), failures(doc_out))
```

```python
# t018: Apply the same function to a clean baseline and both retained logs.
base_status, baseline = wait(basejob)
print(failures(baseline) == failures(unit_out) + failures(doc_out))
# True
```

A JavaScript notebook on the same task kept three job results in `completed`. The logs totaled **75,616 bytes**. Cell `t020` printed **795 bytes**, including `new failures [] removed failures []`. Both sides had the same 19 failure headings. In `t021`, the model counted individual error messages in `completed` without rerunning the tests. Matching headings alone did not establish that the suite passed.

## One test fixture, four reusable helpers

On Rayon #304, a compile-fail test had to fail for the right reason. Instead of interpreting a fresh compiler dump after every edit, the model built a small interface to the diagnostics in each notebook.

| Notebook | Definition | Later use |
|---|---|---|
| OCaml | `t008`: `rustc_test file` returned an argument list with the corrected metadata paths. | `t009` appended a short-output flag. `t019` requested JSON instead and checked nine source annotations against the primary line, error code and `Send` constraint. |
| Starlark | `t010`: `check(file, short=True)` made diagnostic detail a parameter. | `t011` used the compact default. `t016` passed `False` for an isolated closure case. |
| JavaScript | `t017`: `negResults(path)` returned tuples of line, code, message and relevant notes. | `t019` sliced the tuples, `t020` filtered by line, and `t023` checked them against the annotations. |
| C++ | `t008`: `checkFail(path)` returned a compiler result. `t014` added `summaryFail(text)` to select errors, locations and bound notes. | `t015` tried a smaller fixture. `t016` composed both helpers on the updated full fixture. |

The useful distinction is what the helper **returns**. A printer fixes the presentation up front. A list of tuples can become a filter, a comparison or an assertion in the next cell.

## Other patterns that survived a cell boundary

| Task and notebook | What persisted | What changed later |
|---|---|---|
| Cargo #16585, JavaScript | `t025` defined `showTestResult` and kept `testResult`. The helper printed status, the last 500 characters and, only on failure, part of the failure section. | `t026` extracted snapshot text from the retained failure. `t030` and `t038` reused the helper on successful jobs of 12,496 and 12,576 bytes. Each cell printed **510 bytes**. |
| thiserror #399, Starlark | `t018` turned an inline filter into `summary(status, output)`, selecting warnings, errors, ignored tests and totals. | `t022` through `t024` applied the same filter to three different feature and test configurations. |
| Tree-sitter #5276, C++ | `t007` defined `showjob` over live job handles. It printed `pending` or the exit code and last 700 bytes. | Eight later cells reused it. In `t016` the tail exposed an unknown `int64_t` type in a 10,325-byte build log. |
| DABstep 2528, SQL | `t005` materialized payments (`pay`) and monthly totals (`mo`). `t006` added a candidate-rule view (`cand`). | `t008` joined them into `matches`. In `t010` the model reused the tables to compare row-level fees with a separate grouped calculation in integer millionths. The **35-byte** result included `verified = true`. |

### Four notebooks converged on the same editing operation

The prelude supplies `replace_once`. The model supplied the loop: read once, apply a list of replacements **in memory**, then write once. In a PeerBench rendering task, JavaScript defined this function in `t009` and was still calling it in `t040`:

```js
const patch = (path, pairs) => {
  let s = read(path);
  for (const [before, after] of pairs) s = replace_once(s, before, after);
  write(path, s);
};
```

The same pattern appeared as `changes` in OCaml on Hyper (`t007` to `t024`), `edit` in Starlark on thiserror (`t011` to `t012`) and an `edit` lambda in C++ on Tauri (`t017` to `t037`). A failed match can stop the batch before the write. This is not a lock against concurrent edits.

## How we selected examples

We screened **6,918 successful notebook evaluations** from **444 sessions** (394 Harbor, 50 PeerBench), including historical runs beyond the [published matrix](benchmarks.md). These are candidates, not counts of reuse. We required two successful evaluations in the same provider and session, including in Auto. We excluded disposable inspections, unlabelled calls, manual cells and scripted probes.

For each example we checked that a later cell used an earlier model-defined binding in the same live notebook. A repeated command, a script saved to disk or a function used only where it was defined did not qualify. `t020` refers to a capture such as `t020_c0.txt` within that trial. We checked cell outputs and, where relevant, the corresponding job logs. Byte counts are not measurements of token, cost or time savings.

## Inspect your own runs

In a trusted checkout, run [the skill](../.agents/skills/what-the-model-doin/SKILL.md) in Freehands:

```text
/what-the-model-doin
/what-the-model-doin <session-id>
```

The skill requires Python 3.12 or later. The first command scans local evals under `$RUNS` (default `~/benchmark-runs`). The second accepts a full ID or a unique prefix of at least eight hex digits and limits analysis to that benchmark or local Freehands session. The report goes to `/tmp/what-the-model-doin.md`. Raw traces are private and are not included in Git. See [eval setup](../evals/README.md) to collect new runs.
