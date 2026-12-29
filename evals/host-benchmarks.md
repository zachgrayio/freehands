# Comparing the Rust and Blood hosts on Linux

Paired measurements of the Rust reference (`//evals:rust_host`) and Blood (`//blood:host`) executables on identical fixtures and worker binaries. This compares the two host applications—not model answer quality (see [docs/benchmarks.md](../docs/benchmarks.md)).

## Live agent memory (Linux, b59b00a)

The cold-build peak below is **compiler** RSS. It is not the memory of a running agent. This separate test measures the optimized interactive host process (not workers, the model fixture, GPU allocations or the entire cgroup). Compared Rust and Blood from `b59b00a` against the pre-fix Blood executable from `332793d`. The Bash worker was byte-identical. [Raw results](results/live-memory-linux-b59b00a.csv) · [PTY driver](../tools/viewport-probe/memory.py).

Each cell is **Rust / Blood before / Blood after**, median of three trials with rotated launch order. MiB from Linux `/proc/PID/status` at the second rendered completion marker: total resident memory includes file-backed code and shared pages, anonymous RSS mostly tracks heap/stack, and peak is the kernel's lifetime RSS high-water mark. Swap was zero. Wall time starts at the first prompt submission, after resume.

| Two-turn workload | Total RSS (MiB) | Anonymous (MiB) | Peak RSS (MiB) | Elapsed (ms) |
| --- | ---: | ---: | ---: | ---: |
| 200 × 18 KB repetitive outputs | 44.8 / 65.5 / **32.4** | 15.9 / 45.8 / **12.6** | 44.8 / 65.5 / **39.6** | 6229 / 8275 / 8430 |
| 200 × 18 KB high-entropy outputs | 44.9 / 65.6 / **37.3** | **16.0** / 46.0 / 17.6 | 44.9 / 65.6 / **44.1** | 8814 / 10886 / 10985 |
| 8 MiB initial transcript, 10 × 18 KB outputs | 58.4 / 99.9 / **32.1** | 29.5 / 80.3 / **12.3** | 61.8 / 99.9 / **46.9** | 718 / 858 / 897 |

The first two start with a 512 KiB SELF input. An isolated loopback Responses server checks every function-call output before acknowledging it. The high-entropy case uses deterministic Base64 to avoid giving compression an easy win. No provider credentials or actual conversations are used. These are memory workloads, not representative model latencies: Rust was faster on each, and anonymous memory was slightly lower for Rust with high-entropy data.

As a separate **desktop spot check**, I replayed the same local ~51 MiB journal and telemetry in isolated profiles with the same workspace and 3684×2032 X11 windows. At 7 s, RSS was 295.4 / 333.1 / 279.5 MiB and PSS was 243.2 / 272.7 / 219.4 MiB. New Blood's peak RSS was still **316.5 vs Rust's 295.4 MiB**, and its anonymous RSS was 136.0 vs 130.3 MiB. These are single process samples, not GPU VRAM or a guarantee about every session. No private journal data is included in the fixtures.

The Blood runtime normally raises glibc's mmap/trim thresholds to ~32/64 MiB for reuse. Repeated transient checkpoint and request buffers stayed in arenas after being freed. Freehands now opts into [lower retention](https://github.com/zachgrayio/blood/pull/15) at startup (512 KiB/1 MiB, Linux glibc, no child environment changes). More mappings and page faults are possible. All hosts using Blood also stream unchanged-file verification in 64 KiB windows, reuse the ordinary checkpoint across both mirrors, share file-index paths and compress large collapsed display outputs only when useful. Nothing changes on disk or on the wire.

To reproduce on Linux, with Python 3.10+ and `pyte==0.8.2 websockets==15.0.1` installed, run:

```sh
bazel build -c opt //src/bin:freehands-rust //:freehands
python3 tools/viewport-probe/memory.py \
  bazel-bin/src/bin/freehands-rust bazel-bin/src/bin/freehands > live.csv
```

To include the pre-fix column, pass `--baseline /path/to/old/freehands` with the matching Bash worker next to it. This manual benchmark is not a test with a timing or resident-size threshold. CI checks the hash allocation budget, rollback, both chat expansion modes and keyboard handling directly.

## Summary findings (`5cc38fc`)

- **Binary & source footprint:** The stripped Blood host is **66.4% smaller** (30.2 MB vs 89.9 MB) and **51.1% fewer physical lines** (35.5k vs 72.6k across `src/**/*.rs` + `gui/src/**/*.rs` vs `blood/*.blood`).
- **Cold `-c opt` build:** Blood used **58.6% less CPU time** (1,432 s vs 3,461 s, including the compiler bootstrap), took **4.7% longer wall time** (259 s vs 248 s), and peaked at **2.96× individual process RSS** (8.26 GiB vs 2.79 GiB).
- **Runtime (27 workloads, 540 paired samples):** Blood had lower median wall time in **23 of 27 workloads** and lower median peak cgroup memory in **all 27**. Rust was faster on Markdown export, Git worktree status/creation, and the compiler-dominated C++ case.
- **Terminal startup vs idle:** Blood reached the first interactive frame faster (**33.5 ms** vs **52.9 ms**) with lower memory (4.07 vs 5.00 MiB), but used **~10.8× more CPU over a 2 s idle window** (**8.78 ms** vs **0.81 ms**) due to periodic polling in background peer/branch threads.

## Cold `-c opt` build (Linux x86-64)

Bazel 9.4.0, Intel i9-12900H, `--jobs=12`, fresh output bases, no local/remote action cache, excluding worker builds.

| Metric | Rust | Blood |
| --- | ---: | ---: |
| Host bytes | 89,857,032 | 30,176,928 |
| Stripped host bytes | 89,857,024 | 30,176,920 |
| Wall seconds | 247.70 | 259.28 |
| User + system CPU seconds | 3,460.71 | 1,431.80 |
| Max individual RSS (KiB) | 2,792,912 | 8,260,924 |
| Physical lines | 72,569 | 35,521 |

## 27-workload comparison

[Raw samples (540 trials)](results/host-linux-5cc38fc.csv). Ten alternating pairs per case after one warm-up pair, each inside a fresh systemd cgroup v2 (`memory.peak` includes kernel/page charges, not RSS). Identical worker binaries and loopback model fixtures; excludes WAN, live auth, inference, and hardware GPU latency.

Each cell is **Rust / Blood** (medians except p90):

| Workload | Wall ms | p90 ms | CPU ms | Peak charged MiB |
| --- | ---: | ---: | ---: | ---: |
| empty-list | 3.26 / 2.66 | 3.71 / 2.88 | 5.88 / 2.40 | 3.82 / 1.60 |
| list-256 | 4.95 / 3.70 | 5.54 / 4.78 | 7.80 / 3.54 | 3.79 / 1.79 |
| export-md | 5.05 / 5.61 | 5.36 / 6.63 | 7.25 / 5.35 | 4.74 / 3.79 |
| export-html | 5.45 / 5.42 | 6.55 / 5.93 | 7.78 / 5.25 | 4.59 / 3.84 |
| mcp-100 | 31.63 / 23.99 | 38.35 / 35.81 | 21.59 / 11.79 | 7.57 / 5.28 |
| discovery | 3.64 / 3.08 | 3.86 / 3.41 | 5.75 / 2.97 | 3.42 / 1.62 |
| search | 5.69 / 3.86 | 6.58 / 4.45 | 7.57 / 5.15 | 4.61 / 2.79 |
| worktree | 4.62 / 5.90 | 4.85 / 6.26 | 6.83 / 5.83 | 3.48 / 1.57 |
| tui | 58.05 / 37.89 | 66.25 / 40.70 | 36.20 / 12.48 | 7.69 / 4.74 |
| idle | 2072.76 / 2056.18 | 2081.27 / 2064.90 | 37.75 / 23.23 | 7.90 / 4.60 |
| undo | 199.60 / 141.85 | 227.56 / 159.85 | 182.13 / 122.15 | 13.34 / 11.86 |
| worktree-add | 72.17 / 73.98 | 77.93 / 85.71 | 44.88 / 43.90 | 13.51 / 11.84 |
| acp-list | 26.01 / 11.00 | 36.17 / 19.87 | 27.49 / 5.23 | 6.68 / 1.99 |
| acp-load | 57.85 / 37.60 | 65.74 / 46.30 | 45.89 / 13.74 | 6.92 / 3.81 |
| acp-1 | 56.11 / 33.49 | 61.45 / 38.94 | 32.98 / 10.47 | 6.96 / 3.68 |
| acp-4 | 141.78 / 116.68 | 154.26 / 125.32 | 96.79 / 50.41 | 12.61 / 12.57 |
| snapshot | 154.94 / 126.76 | 170.81 / 130.06 | 116.95 / 98.33 | 12.05 / 10.80 |
| text | 33.93 / 9.13 | 42.52 / 19.62 | 26.00 / 3.77 | 6.38 / 1.79 |
| large | 34.36 / 9.83 | 48.89 / 19.08 | 25.01 / 4.94 | 6.88 / 2.68 |
| bash | 62.13 / 35.77 | 65.55 / 40.35 | 39.81 / 21.87 | 7.77 / 6.57 |
| starlark | 85.46 / 58.61 | 100.23 / 63.04 | 65.12 / 41.49 | 6.80 / 4.77 |
| javascript | 64.24 / 32.55 | 72.12 / 36.99 | 39.81 / 15.52 | 7.05 / 5.74 |
| ocaml | 249.55 / 226.13 | 256.63 / 231.29 | 220.09 / 195.27 | 29.91 / 29.10 |
| sql | 138.07 / 125.29 | 149.13 / 134.21 | 122.21 / 97.09 | 11.32 / 10.39 |
| cpp | 6312.02 / 6344.20 | 6652.99 / 6512.72 | 6291.08 / 6331.63 | 46.67 / 45.61 |
| blood | 67.47 / 37.89 | 75.93 / 43.48 | 48.49 / 25.53 | 6.97 / 4.64 |
| js-10 | 116.37 / 35.06 | 134.14 / 40.91 | 69.62 / 20.29 | 7.61 / 6.29 |

## Reproduce

Requires Linux x86-64 with systemd user cgroup v2 delegation (`memory.peak`), Python 3.10+, and `websockets==12.0`.

```sh
out="$HOME/fh-compare-$(git rev-parse --short HEAD)"
evals/host_build.sh "$out"
bazel build //src/bin:providers //src/bin:optional_code_modes //src/bin:clang_headers
uv venv --python 3.10 "$out/venv"
uv pip install --python "$out/venv/bin/python" websockets==12.0
systemd-run --user --wait --pipe --collect -p Delegate=yes -p RuntimeMaxSec=900 \
  --working-directory="$PWD" "$out/venv/bin/python" evals/host_bench.py \
  "$out" "$out/trials.csv" --runs 10
```

Append `--only CASE` to run a single workload.
