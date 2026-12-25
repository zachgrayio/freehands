# Native Blood text helpers and embedded search

[One Blood source pin](../MODULE.bazel) builds two separate archives. The
[worker](../code_modes/blood/worker.blood) links the REPL and the
[CLI](../src/bin/freehands/search.rs) links bgrep. Neither requires an installed
Blood compiler, an `rg` shim or another search executable on native Bazel builds.

- `count_matches(text, pattern)` returns a `u64` count of non-overlapping
  literals. `replace_once(text, pattern, new)` requires a unique start, so
  replacing `aa` in `aaa` fails even though the count is one. Both reject empty
  patterns. The VM passes separate strings to compiled callbacks. This avoids
  packing the replacement arguments, revalidating them in Rust and copying the
  result back through the bridge. File I/O, jobs and protocol handling stay in Rust.
- `freehands rg` runs bgrep in-process before agent startup. All existing modes
  that fall back to `freehands rg` share it. An installed `rg` still wins in the
  command helpers. `--no-require-git` precedes user arguments so exported trees
  honor `.gitignore` by default. `--require-git` and `--no-ignore` can override it.
  Indexing is opt-in, not enabled by Freehands. The Rust `ignore` and `globset`
  crates remain for workspace operations; the Rust ripgrep CLI and PCRE2 are gone.

**Compatibility:** bgrep has its own diagnostics, version, regex engine and
[documented differences](https://github.com/zachgrayio/blood/blob/1c48a2391ac896fdd2c8948d643c291eb34fd5f2/apps/bgrep/README.md#limits)
including unsupported flags like `--pre`, some `-P` constructs and binary-file
handling. Use system ripgrep for those cases. Linux x64 and macOS arm64 use
Blood's static export and check the trap status. Windows x64 archives COFF
objects and renames the executable entry to preserve runtime initialization.
Cargo-only and cross builds without the matching bootstrap require `rg` on PATH.

## Warm protocol benchmarks

Median milliseconds per call, Linux x86-64, Intel i9-12900H, Bazel `-c opt`.
Five warmups then 51 randomized pairs per case, 1,428 measured calls. Negative
change means lower latency. The timer covers the framed request through the
completed reply, including worker evaluation, file reads and output-file writes,
not client-side result checks, worker startup or model time.

| Read + operation | Rust ms | Blood ms | Change |
|---|---:|---:|---:|
| 64 KiB replace once | 4.133 | 3.765 | −8.9% |
| 64 KiB count LF | 3.578 | 3.522 | −1.6% |
| 64 KiB count pair | 3.554 | 3.507 | −1.3% |
| 64 KiB count four bytes | 3.673 | 3.595 | −2.1% |
| 64 KiB count absent | 3.813 | 3.727 | −2.2% |
| 1 MiB replace once | 5.766 | 4.763 | −17.4% |
| 1 MiB count LF | 3.796 | 3.936 | +3.7% |
| 1 MiB count pair | 4.614 | 4.190 | −9.2% |
| 1 MiB count four bytes | 4.627 | 4.699 | +1.6% |
| 1 MiB count absent | 3.772 | 4.073 | +8.0% |

The text is repeated `let item = 123;` lines with LF and a trailing `XYZ` marker
(three extra bytes). The edit replaces the marker with `updated`; the benchmark
verifies the full edit before timing `.len`. Count needles are LF, ` =`, `let `
and `UnknownSymbol`. Replacement uses the actual `32169d7` worker as control.
That worker had no count helper: the count control is a benchmark-only FFI call
to Rust `worker::count_matches` borrowing both inputs, not the old packing path.
It was built against the typed callbacks at Blood `8138698d`, before the
[short-literal SIMD extension](https://github.com/zachgrayio/blood/commit/1c48a2391ac896fdd2c8948d643c291eb34fd5f2).
The extension only counts simultaneous starts when overlap is impossible.
Counting is a mixed result, not a general win over Rust. Small differences in a
single run should not be treated as stable.

| Search `src/` (264 files) | ripgrep 16.0.0 ms | bgrep 0.1.9 ms | Change |
|---|---:|---:|---:|
| Literal | 15.399 | 12.228 | −20.6% |
| Regex | 16.386 | 13.071 | −20.2% |
| Absent literal | 15.356 | 12.388 | −19.3% |
| List files | 13.371 | 10.664 | −20.2% |

The same final worker launched each headless CLI with an empty search path and
indexing disabled. Timings include starting `freehands rg`, not just scanning.
Sorted output matched for every measured hit and file listing; misses returned
status 1 with no output. This is not a claim of complete ripgrep equivalence.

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
