# Native text helpers and search in the Blood worker

The Rust Freehands CLI embeds ripgrep with PCRE2. The Blood host and the
[Blood worker](../code_modes/blood/worker.blood) each include bgrep from
[the same pin](../MODULE.bazel). No search executable or runtime needs to
be installed separately.

- `count_matches(text, pattern)` returns a `u64` count of non-overlapping
  literals. `replace_once(text, pattern, new)` requires a unique start, so
  replacing `aa` in `aaa` fails even though the count is one. Both reject empty
  patterns. The VM invokes native Blood callbacks. File I/O, jobs, process
  cleanup and protocol handling are implemented in the same worker.
- An installed `rg` still takes precedence. When it is missing, only Blood opts
  into running `freehands_blood rg` for foreground, parallel and managed
  commands, and for the Bash fallback. This child dispatches to bgrep before
  starting a notebook. Other providers still fall back to `freehands rg`.
  `FREEHANDS_EXE` always points to the real host, including inside Blood.
- Both search entries prepend `--no-require-git` so exported trees honor
  `.gitignore` by default. User flags can override this. Indexing stays opt-in.

**Compatibility:** bgrep has its own diagnostics, version, regex engine and
[documented differences](https://github.com/zachgrayio/blood/blob/e9c1c685e9a2967e90fb9f40c461a9683ce9b0d8/apps/bgrep/README.md#limits)
including unsupported flags like `--pre`, some `-P` constructs and binary-file
handling. For those cases install ripgrep or use the Rust host’s `freehands rg`.

## Warm protocol benchmarks

Median milliseconds per call at commit `29ffa7c`, Linux x86-64, Intel i9-12900H,
Bazel `-c opt`. A and B are separate runs of the worker-only implementation,
each with five warmups then 51 randomized pairs per case (1,428 measured calls
per run; 2,856 total). The timer covers the framed request through the
completed reply, including worker evaluation, file reads and output-file writes,
not client-side checks or model time.

| Operation | Rust A | Blood A | Rust B | Blood B |
|---|---:|---:|---:|---:|
| 64 KiB replace once | 1.334 | 1.243 | 1.424 | 1.333 |
| 64 KiB count LF | 1.128 | 1.145 | 1.147 | 1.139 |
| 64 KiB count pair | 1.182 | 1.178 | 1.144 | 1.132 |
| 64 KiB count four bytes | 1.130 | 1.143 | 1.137 | 1.154 |
| 64 KiB count absent | 1.195 | 1.209 | 1.115 | 1.139 |
| 1 MiB replace once | 2.603 | 2.165 | 2.577 | 2.155 |
| 1 MiB count LF | 1.588 | 1.716 | 1.599 | 1.623 |
| 1 MiB count pair | 1.946 | 1.741 | 1.939 | 1.740 |
| 1 MiB count four bytes | 1.916 | 1.911 | 1.932 | 1.905 |
| 1 MiB count absent | 1.579 | 1.698 | 1.577 | 1.734 |
| Search literal | 8.087 | 5.586 | 7.988 | 5.425 |
| Search regex | 8.528 | 6.365 | 8.614 | 6.289 |
| Search absent | 8.229 | 5.435 | 8.240 | 5.504 |
| List files | 6.585 | 5.167 | 6.500 | 5.146 |

The text is repeated `let item = 123;` lines with LF and a trailing `XYZ` marker
(three extra bytes). The edit replaces the marker with `updated`; the benchmark
verifies the full edit before timing `.len`. Count needles are LF, ` =`, `let `
and `UnknownSymbol`. Replacement uses the actual `32169d7` worker as control.
That worker had no count helper: the count control is a benchmark-only FFI call
to Rust `worker::count_matches` borrowing both inputs, not the old packing path,
built with [blood-count-ffi.patch](../tools/worker_bench/blood-count-ffi.patch)
against the same `29ffa7c` source.
1 MiB replacement was 16–17% faster and 1 MiB pair counting was ~10% faster in
both runs, while single-byte and absent counts remained mixed.

Search compares the original worker launching the Rust headless CLI (ripgrep
16.0.0) with the `29ffa7c` worker launching itself (bgrep 0.1.9). Both used an
empty `PATH` and no index on the same 267 files in `src/`. Timings include
starting the search process. Sorted matches and listings agreed; misses returned
status 1 with no output. In both runs, `bgrep` was 21–34% faster across all four
search workloads (including regex).

### Seven-worker protocol latency (Linux x86-64)

Same-host comparison across all seven bundled workers at commit `29ffa7c`
(Bazel `-c opt`, three shuffled 128-cell runs per worker: 3 `initialize`,
288 arithmetic `eval`, and 96 64 KiB `read` samples each; medians in ms):

| Worker | Initialize (ms) | Arithmetic `eval` (ms) | Read 64 KiB (ms) |
|---|---:|---:|---:|
| Starlark | 3.667 | 0.057 | **0.083** |
| JavaScript | 7.310 | **0.052** | 0.093 |
| SQL | 17.925 | 0.278 | 0.469 |
| OCaml | 136.103 | 0.464 | 0.653 |
| Blood | 13.008 | 0.767 | 0.958 |
| C++ | 285.815 | 1.395 | 12.291 |
| Bash | **0.741** | 9.952 | 11.094 |

For Windows x64 Criterion latency, throughput and inspector-pool results, see
[Protocol benchmarks](code-mode-protocol.md#protocol-benchmarks).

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
git worktree add --detach "$d/ffi" 29ffa7c
(cd "$d/base" && bazel build -c opt //src/bin:terminal //code_modes/blood:freehands_blood)
git -C "$d/ffi" apply "$PWD/tools/worker_bench/blood-count-ffi.patch"
(cd "$d/ffi" && bazel build -c opt //code_modes/blood:freehands_blood)
bazel build -c opt //src/bin:terminal //code_modes/blood:freehands_blood
python3 tools/worker_bench/blood.py \
  "$d/base/bazel-bin/code_modes/blood/freehands_blood" \
  "$d/ffi/bazel-bin/code_modes/blood/freehands_blood" \
  bazel-bin/code_modes/blood/freehands_blood \
  "$d/base/bazel-bin/src/bin/terminal" bazel-bin/src/bin/terminal --csv "$d/times.csv"
git worktree remove "$d/base"
git -C "$d/ffi" apply -R "$PWD/tools/worker_bench/blood-count-ffi.patch"
git worktree remove "$d/ffi"
```
