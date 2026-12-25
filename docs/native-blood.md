# Native text helpers and search in the Blood worker

**The Freehands CLI still embeds Rust ripgrep with PCRE2.** Only the
[Blood worker](../code_modes/blood/worker.blood) links bgrep, in the same
archive as its REPL. The existing [Blood pin](../MODULE.bazel) supplies both.
There is no new executable or runtime to distribute. The Linux x64 worker
increased from 89,204,896 to 95,668,984 bytes uncompressed (+6.2 MiB).

- `count_matches(text, pattern)` returns a `u64` count of non-overlapping
  literals. `replace_once(text, pattern, new)` requires a unique start, so
  replacing `aa` in `aaa` fails even though the count is one. Both reject empty
  patterns. The VM passes separate strings to compiled callbacks. This avoids
  packing the replacement arguments, revalidating them in Rust and copying the
  result back through the bridge. File I/O, jobs and protocol handling stay in Rust.
- An installed `rg` still takes precedence. When it is missing, only Blood opts
  into running `freehands_blood rg` for foreground, parallel and managed
  commands, and for the Bash fallback. This child dispatches to bgrep before
  starting a notebook. Other providers still fall back to `freehands rg`.
  `FREEHANDS_EXE` always points to the real host, including inside Blood.
- Both search entries prepend `--no-require-git` so exported trees honor
  `.gitignore` by default. User flags can override this. Indexing stays opt-in.

**Compatibility:** bgrep has its own diagnostics, version, regex engine and
[documented differences](https://github.com/zachgrayio/blood/blob/1c48a2391ac896fdd2c8948d643c291eb34fd5f2/apps/bgrep/README.md#limits)
including unsupported flags like `--pre`, some `-P` constructs and binary-file
handling. For those cases run `freehands rg` explicitly or install ripgrep.

## Warm protocol benchmarks

Median milliseconds per call, Linux x86-64, Intel i9-12900H, Bazel `-c opt`.
A and B are separate runs of the worker-only implementation, each with five
warmups then 51 randomized pairs per case (1,428 measured calls per run).
Compare within runs: absolute timings varied substantially. The timer covers
the framed request through the completed reply, including worker evaluation,
file reads and output-file writes, not client-side checks or model time.

| Operation | Rust A | Blood A | Rust B | Blood B |
|---|---:|---:|---:|---:|
| 64 KiB replace once | 3.171 | 2.865 | 8.079 | 8.343 |
| 64 KiB count LF | 2.636 | 2.654 | 6.706 | 6.725 |
| 64 KiB count pair | 2.726 | 2.669 | 6.938 | 6.879 |
| 64 KiB count four bytes | 2.610 | 2.514 | 7.552 | 7.782 |
| 64 KiB count absent | 2.737 | 2.556 | 4.555 | 4.688 |
| 1 MiB replace once | 5.273 | 4.404 | 10.584 | 9.145 |
| 1 MiB count LF | 3.281 | 3.439 | 8.369 | 8.812 |
| 1 MiB count pair | 5.157 | 4.507 | 9.706 | 9.333 |
| 1 MiB count four bytes | 5.279 | 5.304 | 10.282 | 10.160 |
| 1 MiB count absent | 4.322 | 4.757 | 8.325 | 10.050 |
| Search literal | 16.260 | 15.905 | 22.912 | 26.912 |
| Search regex | 16.416 | 17.454 | 21.783 | 25.035 |
| Search absent | 16.037 | 15.586 | 18.975 | 20.345 |
| List files | 13.368 | 13.314 | 29.276 | 31.800 |

The text is repeated `let item = 123;` lines with LF and a trailing `XYZ` marker
(three extra bytes). The edit replaces the marker with `updated`; the benchmark
verifies the full edit before timing `.len`. Count needles are LF, ` =`, `let `
and `UnknownSymbol`. Replacement uses the actual `32169d7` worker as control.
That worker had no count helper: the count control is a benchmark-only FFI call
to Rust `worker::count_matches` borrowing both inputs, not the old packing path.
It was built against the typed callbacks at Blood `8138698d`, before the
[short-literal SIMD extension](https://github.com/zachgrayio/blood/commit/1c48a2391ac896fdd2c8948d643c291eb34fd5f2).
The extension only counts simultaneous starts when overlap is impossible.
The 1 MiB replacement took 14–16% less time in both runs, but counting was mixed.

Search compares the original worker launching the Rust headless CLI (ripgrep
16.0.0) with the new worker launching itself (bgrep 0.1.9). Both used an empty
PATH and no index on the same 263 files in `src/`. Timings include starting the
search process. Sorted matches and listings agreed; misses returned status 1
with no output. **No consistent search speedup:** regex was slower both times.
Measurements from the earlier prototype linking bgrep into the main CLI do
not apply to this arrangement.

## Reproduce on Linux

Build from the repository root. The temporary worktrees keep the
[FFI control](../tools/worker_bench/blood-count-ffi.patch) out of production.
The commands below use the final pin for both count variants so that the only
source difference is the callback. To reproduce the original count control
exactly, set `blood_source` in the `ffi` worktree to `8138698d33265b3f513af05f25208672067c7af7`
(SHA-256 `b3ad2d0606b62c87c234100be3be2fbe95565ee69ee4a23320e0f2634b6fb16c`).

```sh
d=$(mktemp -d)
git worktree add --detach "$d/base" 32169d7
git worktree add --detach "$d/ffi" HEAD
(cd "$d/base" && bazel build -c opt //src/bin:terminal //code_modes/blood:freehands_blood)
(cd "$d/ffi" && git apply tools/worker_bench/blood-count-ffi.patch && bazel build -c opt //code_modes/blood:freehands_blood)
bazel build -c opt //src/bin:terminal //code_modes/blood:freehands_blood
python3 tools/worker_bench/blood.py \
  "$d/base/bazel-bin/code_modes/blood/freehands_blood" \
  "$d/ffi/bazel-bin/code_modes/blood/freehands_blood" \
  bazel-bin/code_modes/blood/freehands_blood \
  "$d/base/bazel-bin/src/bin/terminal" bazel-bin/src/bin/terminal --csv "$d/times.csv"
git worktree remove "$d/base"
(cd "$d/ffi" && git apply -R tools/worker_bench/blood-count-ffi.patch)
git worktree remove "$d/ffi"
```
