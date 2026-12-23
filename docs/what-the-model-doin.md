# What the model built for itself

On SymPy #14248, three test jobs produced **75,616 bytes**. The model's JavaScript cell printed **795 bytes** (`t020_c0.txt`). The useful part was one line: `new failures [] removed failures []`.

The tests were still failing. To find out whether its patch was responsible, the model ran unit tests and doctests against the working tree and a clean copy of `HEAD`. In a JavaScript cell it compared the failure headings, not the exit codes. Both sides had the same 19 headings. It kept the logs in memory and counted individual error messages in the next cell without rerunning anything. A separate Starlark run built a similar comparison using the failing test names and error lines.

That distinction matters: a matching set of headings is evidence about regressions, not a passing suite. The baseline shell used `|| true` so it could finish both runs.

The reusable idea is to **keep the evidence, print the difference**. Here is the comparison in simplified form:

```js
const headings = log => log.split('\n').filter(line => /^_+ sympy/.test(line));
const before = headings(baseline.output);
const after = headings(unit.output + '\n' + docs.output);
print('new failures', after.filter(h => !before.includes(h)));
print('removed failures', before.filter(h => !after.includes(h)));
```

## When less context costs more uncached input

On SGLang, a Bash session turned a one-off edit into `trim.py`. It preserved the last three transcript items and replaced older tool outputs longer than 2,000 characters with the call description. The model ran it 11 times. After **all 11**, the next request had fewer input tokens but zero cached tokens.

| First script invocation (`t049_c0.txt`) | Input tokens | Cached | Uncached |
|---|---:|---:|---:|
| Request that wrote and ran the script | 76,701 | 73,847 | 2,854 |
| Next request | 22,307 | 0 | 22,307 |

Other sessions were more selective. An OCaml run replaced old listings with reminders that the files were still available. On Tauri, JavaScript kept the output containing a specific function and shortened other large results. None of the 11 follow-up requests reported server compaction. These are adjacent requests, not a controlled cost comparison. Filtering a result **before** it enters the transcript avoids rewriting that part of the cached history later.

## One problem, five compiler harnesses

Rayon #304 needed a test that **fails for the right reason**. In seven of nine Freehands attempts, the model encountered a misleading failure: `rustc` found a metadata stub instead of checking the code. In all seven, the next tool call reached the intended type errors. The model kept the corrected invocation and built on it.

| Code mode | What the model added | What it used it for |
|---|---|---|
| Bash | A temporary `check-rayon.sh` taking a source file | Switched from `.rlib` to `.rmeta`, isolated a closure case, then compiled a positive public API example with the same script. |
| OCaml | `rustc_test` built argument lists; `check_early_errors` parsed JSON diagnostics | Compared primary line numbers and error codes with source annotations and asserted that every diagnostic mentioned `Send`. |
| Starlark | `check` for short diagnostics, then `validate_nosend` for exact comparisons | Checked the compiler exit code and compared expected and actual line-to-code dictionaries. |
| JavaScript | `negResults` reduced diagnostics to line, code, message and relevant notes | Inspected only the changed lines, then checked the complete list against the annotations. |
| C++ | `checkFail` took a fixture path; `summaryFail` selected diagnostic lines | Reused the compiler setup for an isolated closure fixture and the full test after editing it. |

This pattern also appeared in the controls. Python Freehand wrote a temporary `rayon-rustc` script; Codex saved and reloaded a named `rustc` command. The difference was where the model kept its tool: a file, a stored command or a live notebook binding. In one Auto run, the final JavaScript check compared all nine diagnostics and returned an 82-byte confirmation (`t021_c0.txt`).

## Small tools that changed the next call

| Task | Observed behavior |
|---|---|
| Cargo #16585, JavaScript | `showTestResult` printed status and a 500-character tail, plus a failure section on error. A failed job produced a 5,013-byte cell. Two successful jobs of 12,496 and 12,576 bytes each produced **510 bytes**. Between runs it parsed the retained failure log to draft test expectations. Those still need independent review. |
| thiserror #399, Starlark | The model first filtered a log inline, then made `summary(status, output)` for warnings, errors, ignored tests and totals. It added a longer tail on failure. A 7,046-byte job became a 1,883-byte cell. The same function handled three later test configurations. |
| Tree-sitter #5276, C++ | `showjob` combined `poll` and `wait`: print `pending`, or status and the last 700 bytes. The model checked builds while reading source. A failed 10,325-byte job still surfaced the unknown `int64_t` type. |
| SGLang streaming parser, OCaml | An OCaml helper generated a Python sweep over every two-chunk split of a message. It printed the count and first counterexample per failing format. Two formats failed at 16 boundaries each. The model reused the sweep after edits and changed the surrounding text. |
| DABstep 2528, SQL | The model saved payments, monthly aggregates and candidate rules. It calculated the fee change row by row, then regrouped by transaction type and checked the saved answer in integer millionths. After correcting an ambiguous column, the final **35-byte** result included `verified = true`. |
| PeerBench refactor, OCaml | A `split` helper refused existing child files and rechecked the parent against a snapshot before and after writing the children. It split the protocol tests, state tests and session module. This catches some concurrent changes; it is not an atomic multi-file edit. |

### Four languages, one editing pattern

In Hyper (OCaml), thiserror (Starlark), Tauri (C++) and a shared rendering refactor (JavaScript), the model wrapped `replace_once` in the same operation: read a file once, apply a list of exact replacements in memory, then write once. If a later match failed, the helper had not yet written the earlier replacements. That protects one file from a partial batch, not from a concurrent writer.

### Auto: switch tools, keep the experiment

In 32 archived Auto coding sessions, 23 used Bash and JavaScript. All 23 started in Bash; 19 returned to Bash after selecting JavaScript. On Tree-sitter, JavaScript reused one WebAssembly scanner check against the original and rebuilt binaries. The first hit an assertion, the second passed, and the same harness then tested heap boundaries. On DABstep 1819, SQL calculated the total but rejected a CSV export option. Starlark wrote and read back the already computed value. The model transferred a scalar, not a live database connection.

## What the logs establish

We reviewed local logs from 63 run directories, including retries, older prompts and unfinished tasks beyond the [published matrix](benchmarks.md). We counted each Freehands session ID once, excluded scripted probes and summary-only runs, and kept Python Freehand and Codex separate. Older logs without provider labels contribute to overall call counts, not per-language totals.

| Evidence | Sessions | Calls with results |
|---|---:|---:|
| Harbor: tool events matched to saved output files | 587 | 9,424 |
| PeerBench: ACP calls matched to result updates | 317 | 6,188 |
| **Total** | **904** | **15,612** |

Harbor also recorded 373 background jobs with separate logs. For example, in the Auto Cargo run, jobs 3, 5 and 7 map to `t025_c0.txt`, `t030_c0.txt` and `t038_c0.txt`. A file number is a turn, not a call count: a single turn can contain multiple calls.

Of the 116 job logs at least 4 KiB long, **50** had a short tail match across **33 sessions**. Each match required the final 500 bytes to be unique among that session's job logs and present in exactly one cell output, under 40,000 bytes and at most half the job size. The matching cells used JavaScript (22 jobs), Starlark (21) or C++ (7). This misses summaries that discard the tail, and a match alone does not prove intent.

Output sizes are **bytes, not token or time savings**. Only the context example uses the API's recorded token counts. A short preview can also come from the harness: one SymPy search wrote 1,412,448 bytes, but its journal showed only 40,282 bytes and a truncation notice. For the examples above, we checked the submitted code, subsequent calls and their outputs. The [code modes](code-modes.md) already supply primitives such as `wait`; the examples here are the model's combinations of them.

## Inspect your own runs

In a trusted checkout, run [the skill](../.agents/skills/what-the-model-doin/SKILL.md) in Freehands:

```text
/what-the-model-doin
/what-the-model-doin <session-id>
```

The skill requires Python 3.12 or later. The first command scans local evals under `$RUNS` (default `~/benchmark-runs`). The second accepts a full ID or a unique prefix of at least eight hex digits and limits analysis to that benchmark or local Freehands session. The report goes to `/tmp/what-the-model-doin.md`. Raw traces are private and are not included in Git. See [eval setup](../evals/README.md) to collect new runs.
