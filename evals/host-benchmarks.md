# Comparing the Rust and Blood hosts on Linux

**Latest runtime results:** [active desktop and terminal CPU, 44 paired workloads and checkpoint controls](host-cpu.md) on 9f49e69. The earlier launch, memory and cold-build measurements below retain their original revisions.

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

## Merged Freehands 0.2.0 (`750de00`)

[Raw samples](results/host-linux-750de00.csv) · [Historical pre-merge data](results/host-linux-5cc38fc.csv) · [Reproduction](#reproduce)

- Blood had lower median wall time in **17/27** workloads, lower CPU time in **19/27** and lower median peak cgroup memory in **19/27**. The smallest differences can fall within run-to-run noise. This is not a universal speedup.
- **Tool turns:** Rust was faster for every standalone worker and `js-10`, and used less peak memory for those eight cases. The same workers ran under both hosts. Blood takes a recoverable snapshot before the first executable tool in solo `exec`; Rust skips it without `--peer`. The `snapshot` fixture explicitly requires a persisted checkpoint on both. Pure text turns need no snapshot.
- **Terminal:** The median from launch to a visible Send control was **51.10 ms Rust / 44.96 ms Blood**. During the separate two-second idle sample, Rust used **0.93 ms** CPU and emitted 25 bytes vs **3.96 ms** and 0 bytes for Blood. These are not key-to-glyph timings. The older probe used the trust banner rather than the interactive composer as its readiness signal.

## Cold `-c opt` build (Linux x86-64)

**Historical (`750de00`), not current build costs.** This run used a prebuilt Linux wgpu-native SDK. Since [`e55992c`](https://github.com/zachgrayio/freehands/commit/e55992c), Bazel builds the pinned Vulkan/WGSL subset of wgpu-native from source for [memory hints](https://github.com/gfx-rs/wgpu-native/pull/619). Cold Linux builds now also compile wgpu-core, wgpu-hal and naga. The times below exclude that work.

One cold build per host, Bazel 9.4.0, Intel i9-12900H, `--jobs=12`, fresh source and output bases, no local/remote action cache. Includes compiler bootstrap for Blood. Downloads may be cached; worker builds are excluded. Physical lines count `src/**/*.rs` and `gui/src/**/*.rs` vs top-level `blood/*.blood`, including in-tree tests. This does not include the Blood fork, external dependencies or workers.

| Metric | Rust | Blood |
| --- | ---: | ---: |
| Host bytes | 89,928,200 | 30,799,984 |
| Stripped host bytes | 89,928,192 | 30,799,976 |
| Wall seconds | 256.54 | 261.13 |
| User + system CPU seconds | 3,624.94 | 1,458.58 |
| Max individual RSS (KiB) | 2,753,120 | 9,357,036 |
| Physical lines | 72,730 | 43,108 |

## 27-workload comparison

Ten alternating pairs per case after one warm-up pair, each inside a fresh systemd cgroup v2. Identical optimized workers and loopback model fixtures; excludes WAN, live auth, inference, optional downloads and hardware GPU latency. Each cell is **Rust / Blood**. Median peak means the median of per-invocation `memory.peak` (including children, kernel and page charges), **not host RSS**. p90 is interpolated over ten observations.

| Workload | Wall ms | p90 wall ms | CPU ms | Peak MiB |
| --- | ---: | ---: | ---: | ---: |
| `empty-list` | 3.52 / 2.96 | 3.93 / 3.12 | 5.91 / 2.62 | 3.49 / 1.55 |
| `list-256` | 5.61 / 4.56 | 6.58 / 5.05 | 7.99 / 4.42 | 3.58 / 1.65 |
| `export-md` | 5.09 / 5.80 | 5.99 / 6.62 | 7.44 / 5.66 | 4.60 / 3.10 |
| `export-html` | 6.49 / 6.20 | 7.07 / 7.34 | 9.04 / 6.05 | 4.81 / 3.39 |
| `mcp-100` | 31.55 / 27.85 | 33.98 / 33.49 | 24.12 / 14.94 | 7.50 / 5.18 |
| `discovery` | 3.74 / 3.20 | 4.08 / 3.45 | 5.62 / 2.84 | 3.54 / 1.43 |
| `search` | 5.46 / 4.43 | 6.52 / 4.67 | 7.96 / 6.09 | 4.43 / 2.56 |
| `worktree` | 4.78 / 3.48 | 5.05 / 3.85 | 7.14 / 3.27 | 3.55 / 1.57 |
| `tui` | 57.15 / 47.69 | 62.56 / 55.25 | 37.64 / 27.26 | 7.72 / 5.15 |
| `idle` | 2080.28 / 2059.61 | 2087.52 / 2073.54 | 39.06 / 31.27 | 7.54 / 5.08 |
| `undo` | 203.92 / 145.26 | 210.08 / 153.43 | 185.51 / 122.54 | 13.70 / 12.62 |
| `worktree-add` | 79.47 / 81.67 | 88.09 / 87.35 | 51.85 / 48.74 | 13.81 / 12.11 |
| `acp-list` | 41.24 / 35.61 | 46.21 / 40.94 | 29.09 / 18.38 | 6.96 / 4.87 |
| `acp-load` | 59.44 / 49.89 | 64.42 / 58.25 | 44.27 / 38.48 | 6.96 / 5.47 |
| `acp-1` | 55.83 / 47.77 | 62.72 / 53.15 | 34.18 / 23.93 | 6.93 / 5.15 |
| `acp-4` | 129.02 / 115.86 | 138.74 / 120.89 | 86.58 / 74.45 | 13.05 / 11.60 |
| `snapshot` | 152.14 / 129.70 | 159.79 / 134.33 | 121.71 / 101.20 | 12.12 / 11.06 |
| `text` | 45.64 / 32.88 | 49.90 / 41.06 | 27.32 / 18.24 | 6.83 / 4.93 |
| `large` | 45.06 / 28.05 | 51.44 / 35.79 | 28.14 / 17.29 | 6.77 / 5.12 |
| `bash` | 61.61 / 92.15 | 66.26 / 97.85 | 42.09 / 78.75 | 7.83 / 8.92 |
| `starlark` | 61.67 / 89.60 | 67.40 / 97.22 | 40.48 / 72.42 | 6.79 / 7.39 |
| `javascript` | 58.50 / 86.77 | 66.19 / 90.06 | 39.89 / 69.30 | 7.24 / 8.73 |
| `ocaml` | 248.77 / 281.07 | 258.56 / 289.12 | 218.12 / 254.44 | 29.86 / 31.65 |
| `sql` | 70.05 / 97.02 | 75.52 / 98.83 | 55.28 / 83.57 | 11.23 / 13.01 |
| `cpp` | 381.78 / 407.44 | 389.75 / 417.44 | 353.53 / 383.56 | 46.16 / 48.12 |
| `blood` | 60.73 / 92.21 | 67.71 / 95.62 | 44.11 / 77.13 | 6.80 / 7.59 |
| `js-10` | 118.20 / 162.06 | 128.07 / 167.75 | 73.89 / 138.59 | 7.25 / 9.69 |

## Reproduce

Requires Linux x86-64 with systemd user cgroup v2 delegation (`memory.peak`), Python 3.10+, and `websockets==12.0`.

```sh
out="$HOME/fh-compare-$(git rev-parse --short HEAD)"
evals/host_build.sh "$out"
bazel build -c opt //src/bin:providers //src/bin:optional_code_modes //src/bin:clang_headers
uv venv --python 3.10 "$out/venv"
uv pip install --python "$out/venv/bin/python" websockets==12.0
systemd-run --user --wait --pipe --collect -p Delegate=yes -p RuntimeMaxSec=900 \
  --working-directory="$PWD" "$out/venv/bin/python" evals/host_bench.py \
  "$out" "$out/trials.csv" --runs 10
```

Append `--only CASE` to run a single workload.
