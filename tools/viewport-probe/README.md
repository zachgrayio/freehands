# Conversation rendering performance

## Current renderer

From the repository root, run the [integrated renderer test](../../src/bin/freehands/ui/chat/feed/render/tests.rs) with Bazel (on Windows, use `//src/bin:cli_test_windows`):

```sh
bazel test -c opt //src/bin:cli_test --test_arg=--ignored --test_arg=viewport_speed --test_arg=--nocapture --test_output=all
```

## Historical comparison

The probe reads the pre-virtualization source from Git, so your clone must contain commit `948bf8d`.
Run from the repository root on Windows (Git Bash) or Linux (native filesystem):

```sh
bash tools/viewport-probe/run.sh check system counts
bash tools/viewport-probe/run.sh jemalloc     # Linux only
bash tools/viewport-probe/run.sh repeat       # five trials at 1,000 pages
```

With no arguments the script runs all except `repeat`. It copies Freehands into a
temporary directory and patches only that copy. It fetches the dependencies for
the host before building release-mode tests offline. No API calls, user journals
or real terminals are needed. Results, build logs and the experiment lockfile
are under `target/viewport-probe/{Windows,Linux}/`. `PROBE_MODES` (space separated)
and `PROBE_SIZES` (comma separated) restrict single-pass runs. Counts use
`COUNT_SIZES` (default `1000`). `repeat` alternates mode and allocator order.

## What is measured

`Feed::draw` on Ratatui TestBackend, not an entire app or terminal emulator.
Synthetic styled rows wrap twice at 120×40: 20 logical rows/page. First draw
excludes creation of the feed. The resize is a single transition to 92×40 at
the end of each workload series. Warm cases measure 160 frames each: no change,
one-line scroll, eight pages up then down, appending visible rows, appending
while reading history, and an unchanged mixed screen including Markdown and
Bash folds. Appends exclude the cost of creating the new row. `frame_p50_ns`
also includes the background, buffer diff, test backend, and reset. `repeat`
produces five independent process medians per mode and allocator. Use the median
of the five `feed_p50_ns` values for the tables below, not `feed_p95_ns`.

`counts.csv` uses a separate system allocator instrumentation build; disregard
its timings. `allocs`, `reallocs` and `bytes` are averages per feed draw
(bytes include growth, not the full size of each reallocated block). `net_bytes`
is cumulative for that series. `hwm_kib` is Linux process peak RSS including
fixtures, not cache size. Zero in a non-instrumented column means unavailable.

All variants share existing height measurement and scrolling. The experiment
extracts common prefix/style preparation from `Row::view`. The Cells variant stores native
buffers; Wrap uses `ratatui-textwrap` 0.0.2 Paragraph-compatible styled lines
painted directly; Both also caches those cells. Slots are indexed by logical
row modulo twice the viewport height (cap 256). Cache eligibility: widths 8–256,
rows of at most eight screen lines, 128 spans and 4 KiB. Folds, search highlights,
selection, help, resume dividers and oversized rows use the existing path.
This bounds the extra cache, not the history. The test compares every cell to
baseline for scripted changes; it is not an exhaustive Unicode or UI proof.

## Results on 948bf8d (1,000 pages, µs per feed draw)

| Windows system | Static | Line scroll | Page | Append | Offscreen append | Mixed |
|---|---:|---:|---:|---:|---:|---:|
| Baseline | 104.0 | 106.7 | 106.1 | 105.1 | 106.7 | 41.2 |
| Cells | 17.8 | 28.0 | 144.8 | 26.0 | 19.8 | 13.0 |
| Wrap | 73.9 | 84.0 | 285.1 | 83.2 | 76.8 | 24.7 |
| Both | 17.2 | 33.7 | 328.9 | 36.1 | 20.5 | 13.5 |

| Debian WSL2 | Static | Line scroll | Page | Append | Peak RSS MiB |
|---|---:|---:|---:|---:|---:|
| Baseline system | 84.6 | 88.1 | 88.5 | 81.4 | 14.6 |
| Baseline jemalloc | 86.1 | 87.1 | 87.4 | 82.8 | 15.5 |
| Cells system | 18.2 | 26.5 | 127.9 | 24.8 | 15.5 |
| Cells jemalloc | 17.3 | 25.4 | 125.2 | 24.4 | 16.7 |

On Windows static text dropped from 180 allocations + 220 reallocations to
zero for all caches. Mixed screens still needed 10 + 10 for Cells vs 160 + 75.
These measurements favored native Cells and system allocation for static redraws. Page jumps are slower: on misses we
pay for rendering, allocation and copying. Try skipping admission while paging
and reusing cell buffers. At 10,000 pages Cells still took 519 ms on first draw
and 516 ms to resize, compared with 18.5 µs for a warmed static redraw. Address
history-wide height calculation separately; no variant virtualizes that work.
