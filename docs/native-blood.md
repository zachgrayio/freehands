# Native text helpers and search in Blood

The Rust host embeds `ripgrep` (with PCRE2). The Blood host and [Blood worker](../code_modes/blood/worker.blood) embed `bgrep` from the pinned Blood fork, requiring no external search executable or runtime.

## Behavior & compatibility

- **Text helpers:** `count_matches(text, pattern)` counts non-overlapping literal matches; `replace_once(text, pattern, new)` requires a unique match start (rejecting overlapping matches like `"aa"` in `"aaa"`). Both reject empty patterns and invoke native Blood callbacks directly from the VM.
- **Search fallback:** An installed `rg` on `PATH` still wins. When missing, `freehands rg` (and Blood worker command helpers) dispatch to built-in `bgrep` with `--no-require-git` prepended so exported trees honor `.gitignore`.
- **Compatibility limits:** `bgrep` has its own diagnostics, regex engine, and [documented differences](https://github.com/zachgrayio/blood/blob/324c2215ffac44dfd11539ec53b6a0d31a94775b/apps/bgrep/README.md#limits) (no `--pre`, some PCRE `-P` constructs, different binary-file handling). Install `ripgrep` or use the Rust host's `freehands rg` when strict ripgrep compatibility is required.

## Warm protocol benchmarks (Linux x86-64)

Intel i9-12900H, Bazel `-c opt`, two independent runs (51 randomized pairs per case after 5 warmups; 2,856 total calls). Times cover the framed request through completed reply (medians in ms):

| Operation | Rust A | Blood A | Rust B | Blood B |
| --- | ---: | ---: | ---: | ---: |
| 64 KiB `replace_once` | 1.334 | 1.243 | 1.424 | 1.333 |
| 64 KiB `count_matches` (LF / pair / 4B / absent) | 1.13–1.20 | 1.14–1.21 | 1.12–1.15 | 1.13–1.15 |
| 1 MiB `replace_once` | 2.603 | 2.165 | 2.577 | 2.155 |
| 1 MiB `count_matches` (pair) | 1.946 | 1.741 | 1.939 | 1.740 |
| 1 MiB `count_matches` (LF / 4B / absent) | 1.58–1.92 | 1.70–1.91 | 1.58–1.93 | 1.62–1.91 |
| Search literal (`src/`, 267 files) | 8.087 | 5.586 | 7.988 | 5.425 |
| Search regex (`src/`, 267 files) | 8.528 | 6.365 | 8.614 | 6.289 |
| Search absent | 8.229 | 5.435 | 8.240 | 5.504 |
| List files | 6.585 | 5.167 | 6.500 | 5.146 |

Native Blood was **16–17% faster** on 1 MiB `replace_once`, **~10% faster** on 1 MiB pair counting, and **21–34% faster** across all four search workloads (`bgrep` vs embedded `ripgrep` with empty `PATH`).

### Seven-worker protocol latency (Linux x86-64)

Three shuffled 128-cell runs per bundled worker (`-c opt`, medians in ms):

| Worker | Initialize (ms) | Arithmetic `eval` (ms) | Read 64 KiB (ms) |
| --- | ---: | ---: | ---: |
| Starlark | 3.667 | 0.057 | **0.083** |
| JavaScript | 7.310 | **0.052** | 0.093 |
| SQL | 17.925 | 0.278 | 0.469 |
| OCaml | 136.103 | 0.464 | 0.653 |
| Blood | 13.008 | 0.767 | 0.958 |
| C++ | 285.815 | 1.395 | 12.291 |
| Bash | **0.741** | 9.952 | 11.094 |

For Windows x64 Criterion latency, throughput and inspector-pool results, see [Protocol benchmarks](code-mode-protocol.md#protocol-benchmarks).
