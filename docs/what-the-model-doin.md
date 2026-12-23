# What the model doin?

A collection of observations from real tasks showing how models build reusable tools for themselves in [code mode](code-modes.md). Each entry follows a helper or result from the cell where the model created it to a later cell where it put it to work.

## Add an observation

Append one entry at the end of this page in a pull request, or [open an issue](https://github.com/zachgrayio/freehands/issues/new) with the same details. Use a descriptive title, not a sequence number. Include only short, redacted excerpts you can share. Leave out raw transcripts, session IDs, private paths, credentials and task answers.

```markdown
---

## What the helper did (language, task or project)

**Problem.** What was difficult, expensive or uncertain?

**Definition.** Show the earlier cell and name the binding it created.

**Reuse.** Show the later cell. What did the model learn or change in between?

**Result.** Give a verified outcome or limitation and cite the turns or public source.
```

## Inspect your own runs

In a trusted checkout, run [the skill](../.agents/skills/what-the-model-doin/SKILL.md) in Freehands:

```text
/what-the-model-doin
/what-the-model-doin <session-id>
```

The skill requires Python 3.12 or later. The first command scans local evals under `$RUNS` (default `~/benchmark-runs`). The second accepts a full ID or a unique prefix of at least eight hex digits and limits analysis to that benchmark or local Freehands session. The report goes to `/tmp/what-the-model-doin.md`. Raw traces are private and are not included in Git. See [eval setup](../evals/README.md) to collect new runs.

### About the initial examples

We screened 6,918 successful notebook evaluations from 444 sessions (394 Harbor, 50 PeerBench), including historical runs beyond the [published matrix](benchmarks.md). These are candidates, not counts of reuse. We required two successful evaluations in the same provider and session. Each example above has a later use of an earlier model-defined binding. We checked saved outputs, including intervening failures. Bytes are not measured token or time savings.

---

## Recover a patch as data (OCaml, Reqwest)

**Problem.** A replacement matched two blocks of code. How could the model target just one without regenerating the patch?

At `t011`, `replace_once` reported matches at lines 2640 and 2793. The failed cell did not save its bindings. The model retrieved a previous draft from its own transcript as text. In `t013` it extracted the OCaml raw strings, numbered them and printed a short preview of each:

```ocaml
let pieces =
  let re = Re.(compile (seq [str "{|"; group (non_greedy (rep any)); str "|}"])) in
  Re.all re draft |> List.map (fun g -> Re.Group.get g 1) |> Array.of_list

let () = Array.iteri (fun i s ->
  Printf.printf "%d %s\n" i (Base.String.prefix s 75)) pieces
```

There were ten fragments. The first eight were four before/after pairs. The last two were a test change and the body of a new module. In `t014` the model reused `cut` and `edits`, two helpers it had defined back in `t010`:

```ocaml
let prefix = cut c "impl ClientRef {" pieces.(6) in
edits c [pieces.(0), pieces.(1);
         pieces.(2), pieces.(3);
         pieces.(4), pieces.(5);
         prefix ^ pieces.(6), prefix ^ pieces.(7);
         (* other edits omitted *)]
```

`cut` returned the text from the start of `impl ClientRef` up to the ambiguous block. Adding that same prefix on both sides made the match specific without changing the prefix. The model also wrote `pieces.(9)` as the middleware module. In `t015`, all eight cookie tests passed and the no-default-features check succeeded.

---

## Add a check retroactively (OCaml, warranty benchmark)

**Problem.** The model had already submitted a decision when it worked out how to check the reply. Resubmitting it would repeat a side effect.

The model started a ledger in `t012`. Its `submit` function checked the next expected ID and saved the request and response together. Here are the stateful parts:

```ocaml
let submitted : (Json.t * Json.t) list ref = ref []
let submit d =
  let id = str "claim_id" d in
  assert (id = List.nth ids (List.length !submitted));
  (* Send d and decode the reply as response. *)
  submitted := !submitted @ [d, response]
```

After seeing its first reply, the model wrote a validator in `t013`. It applied it to **past** submissions, then wrapped `submit` so every **future** batch got the same check:

```ocaml
let check (d, r) =
  let fields j = List.sort compare (Json.Util.to_assoc j) in
  assert (fields d = fields (Json.Util.member "payload" r)
          && String.length (str "signature" r) > 0)

let send ds = List.iter (fun d ->
  submit d; check (List.hd (List.rev !submitted))) ds

let () = List.iter check !submitted
```

In `t016` the model pulled a generated reference out of the fifteenth response for a later request. In `t017` it rechecked all 20 pairs and verified the ID order without resubmitting anything. The signature check only tested presence, not authenticity.

---

## Ask a second question of the same three jobs (JavaScript, SymPy #14248)

**Problem.** Tests failed after the edit. Were the failures new, or did the clean baseline have them too?

Three jobs produced 75,616 bytes of logs. In `t020` the model kept their results in `completed` and compared the working tree's unit tests and doctests against a clean baseline:

```js
const completed = [fullSuite, fullDocs, baselineJob].map(job => wait(job));
const headings = out => out.split('\n').filter(line => /^_+ sympy/.test(line)).sort();
const compareResults = ([a, b, c]) => {
  let updated = headings(a.output + '\n' + b.output), old = headings(c.output);
  print('new failures', updated.filter(x => !old.includes(x)),
        'removed failures', old.filter(x => !updated.includes(x)));
};
compareResults(completed);
// new failures [] removed failures []
```

The entire cell printed 795 bytes. Both sides had the same 19 failure headings, which did not mean the tests passed. In `t021` the model changed the question from *which tests?* to *which errors, how often?* No jobs ran again for that comparison.

```js
const countErrors = s => s.split('\n')
  .filter(l => /^(\w+Error|\w+Warning):/.test(l))
  .reduce((counts, l) => { counts[l] = (counts[l] || 0) + 1; return counts; }, {});
print(countErrors(completed[0].output));
print(countErrors(completed[2].output));
```

---

## Keep a first-edit snapshot (OCaml, TOML #862)

**Problem.** The model needed a diff against the state it found, even for files edited repeatedly or already modified before the session.

In `t020`, the model made every replacement remember the file's contents **before its first edit**. Subsequent replacements read the current file but never moved that baseline.

```ocaml
let originals = Hashtbl.create 12
let replace f old next =
  let text = read f in
  if not (Hashtbl.mem originals f) then Hashtbl.add originals f text;
  assert (Base.String.is_substring text ~substring:old);
  write f (Base.String.substr_replace_first text ~pattern:old ~with_:next)
```

Six turns later, it added a review operation over the already populated table. The `r` helper invoked a program. The table, not the scratch file, held the history.

```ocaml
let diff () = Hashtbl.iter (fun f text ->
  if read f <> text then (
    write "/tmp/toml-before" text;
    r "diff" ["-u"; "/tmp/toml-before"; f])) originals
```

`diff ()` in `t027` showed nine changed files. The model never had to predict the full file list or assume the checkout started clean.

---

## When a helper remembers the wrong snapshot (Starlark, Cargo #16585)

**Problem.** A new file had been added to the snapshot dictionary, but the existing diff helper could not find it.

On Cargo #16585, `diff` closed over a dictionary of originals. In `t031` the model extended that dictionary by rebinding it:

```python
# t020
def diff(p):
    write('/tmp/cargo_lint_before', orig[p])
    print(run('diff', ['-u', '/tmp/cargo_lint_before', p])[1])

# t031
orig = dict(orig, **{lints: read(lints)})

# t034
diff(lints)  # Key not found
```

The old function still saw the earlier dictionary. The model defined `show_diff` against the newer binding in `t035`, and the diff appeared. A helper that takes the snapshot as an argument would avoid this dependency on when it was defined.

---

## Check several live jobs without blocking (C++, Tree-sitter #5276)

**Problem.** The model needed to track several builds and tests while continuing to inspect source, without waiting on an unfinished job.

`t007` defined a generic lambda over job handles. Eight later cells used it to check different combinations of builds and tests. The handle stayed live when the answer was `pending`.

```cpp
auto showjob = [](auto& j) {
  if (fh::poll(j)) {
    auto r = fh::wait(j);
    std::cout << r.code << " "
              << r.output.substr(r.output.size() > 700 ? r.output.size() - 700 : 0) << "\n";
  } else std::cout << "pending\n";
};
// t008
showjob(sdk); showjob(binOpt); showjob(build);
// t016
showjob(tests);
```

---

## Verify a fee calculation two ways (SQL, DABstep 2528)

**Problem.** Could the model cross-check a row-level fee calculation without reconstructing the input tables and eligibility rules?

`t005` saved payments and monthly totals as `pay` and `mo`. `t006` added the rule view `cand`. `t008` joined them into `matches`. In `t010`, the model regrouped `pay` by transaction type and used integer millionths to check the row-level calculation from `matches`. The 35-byte result included `verified = true`.

---

## Rust Optimization - Benchmarking tool

v3xna:

>been experimenting with freehands for the last couple of days. one interesting thing i found in the logs is how the agent built its own little benchmarking factory to decide which implementation to keep.

>i'm working on a correctness bug in otel arrow, and the obvious fix introduced a 1.89x slowdown. so the agent started storing rust implementations as >strings in its persistent ocaml notebook, deriving new variants through source transformations, compiling them and running paired benchmarks.

>by the fifth experiment, trying out another idea became a few lines of ocaml: take the previous rust implementation, change one line, and benchmark the resulting version against the original.
```ocaml
  let scalar = fast |> rep
    "array.values().to_vec()"
    "Vec::from(array.values().clone())"

  let () = compile_bench "scalar"
    (benchsrc oldfn (candidate scalar));;
```
>the initial benchmark setup cell was 3,348 characters; the final experimental cell was 254. the winning implementation ended up 2.22x faster than the original.

>i imagine codex could have put together a bunch of python scripts too, but my intuition is that this is where freehands' approach shows its value both in terms of token efficiency and how frictionless it makes experimentation. would love to see some benchmarks specifically around longer-running experimental workloads

---
