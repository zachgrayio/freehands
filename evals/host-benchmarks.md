# Comparing the Freehands hosts on Linux

This measures **the same revision's two host binaries**, not the quality of
model answers. It is separate from the [task evaluations](../docs/benchmarks.md).
The Blood binary is a preview. Results are a baseline, not a language comparison
or a claim that all the work performed by the reference port is implemented.

## Reproduce

Run on a quiet x86-64 Linux machine with the project build prerequisites,
GNU time/binutils, Python 3.10+, websockets 12, and a systemd user manager with
delegated cgroup v2 memory accounting (`memory.peak`, Linux 5.19+). Use a new
output path **outside** the repository. No credentials are needed.

```sh
# Build only the two GUI-capable hosts, sequentially, from committed HEAD.
out="$HOME/fh-compare-$(git rev-parse --short HEAD)"
evals/host_build.sh "$out"
# Stage the same worker binaries and headers for both. These aren't timed.
bazel build //src/bin:providers //src/bin:optional_code_modes //src/bin:clang_headers
uv venv --python 3.10 "$out/venv"
uv pip install --python "$out/venv/bin/python" websockets==12.0
systemd-run --user --wait --pipe --collect -p Delegate=yes -p RuntimeMaxSec=900 \
  --working-directory="$PWD" "$out/venv/bin/python" evals/host_bench.py \
  "$out" "$out/trials.csv" --runs 10
```

For an individual workload append e.g. `--only cpp` and choose a fresh CSV
path. The unit bounds the entire invocation. The script must be the only
process in its delegated cgroup at startup. It does not require root or modify
an existing desktop or shell cgroup. It runs real bundled code, so use only
trusted binaries. Use the scripts from this branch with a checkout at `216fe22`
for the original baseline. The build script archives **HEAD** and ignores
uncommitted changes. The original raw data are in
[host-linux-216fe22.csv](results/host-linux-216fe22.csv).

## What is measured

* `-c opt`, Bazel 9.4.0, `--jobs=12`, batch server, fresh output bases, no
  disk/remote action cache or runfile trees. The repository download cache and
  Linux page cache are **not** flushed. `//tools/distribution:executables`
  selects just the Rust host output; `//blood:host` includes the fork compiler
  bootstrap. No worker builds or archive compression in either build. Each
  build is one observation. `/usr/bin/time -v` reports wall and CPU, and a
  maximum **individual** RSS, not the whole build process tree. Compare both
  original and identically stripped copies; runtime uses the originals.
* One excluded warmup pair then ten pairs per case; first host alternates.
  Each sample launches a new process with a private `FREEHANDS_HOME` (a shared
  fixture for read-only inventory/export), sanitized environment, and the same
  `fastbuild` worker files. Wall time includes process launch and shutdown,
  `/bin/sh` cgroup placement, client/server round trips and storage. Setup,
  subsequent validation and reading resource counters are outside that timer.
* Each trial gets a **new cgroup** before `exec`. `cpu.stat:usage_usec`
  includes detached supervisors and workers; `memory.peak` is peak charged
  bytes, including kernel and file charges, **not RSS**. Warm shared pages
  already charged elsewhere may not be counted. A loopback model and the
  Python controller are outside the group. Report medians, not best runs.
* Empty and populated lists (256 sessions), Markdown and HTML export (2,048
  messages), MCP stdio (100 tools), provider discovery, search (256 matching
  files), clean Git worktree status and worktree creation including a checkout
  of 256 files. The worktree, snapshot and undo cases copy the repository
  before the clock starts; they never reuse the previous trial's Git records.
* PTY start/trust/quit records `ready_ms` at the first untrusted-folder frame
  after declining trust, separately from wall time through shutdown. Both
  hosts now register a peer. The idle case measures a two-second interval
  from that frame while draining output, recording its duration, CPU delta,
  output bytes and final `memory.current`. This is not a settled-state RSS
  estimate. Terminal startup results from the first baseline below predate
  the Blood port's peering implementation.
* ACP initialize/list, replay of 2,048 saved journal entries (all checked),
  and creation of one or four concurrent sessions in the same checkout.
  Opening is sequential; sessions stay open until EOF. This includes session
  registration and shutdown, not throughput of simultaneous writers.
* SELF `exec` against a scripted local WebSocket: text, a 64 KiB answer, one
  real evaluation on each provider, and ten sequential JavaScript evaluations
  within one session. The server checks tool results; the driver checks answer,
  step and tool counts. This excludes inference, WAN and TLS. Shared workers
  dominate some cases, particularly C++. The current runner stages all seven
  workers. A peered Bash trial changes a tracked file and adds another, then
  checks the saved snapshot and both files. The matching PTY trial confirms
  undo, waits for completion and verifies both paths were restored. The wall
  time covers the entire edit and undo lifecycle, not isolated restore time.
  These measurements exclude hardware GPU latency and remote login.

```sql
-- Run in DuckDB from the repository root. For p90 use quantile_cont(wall_ms, .9).
SELECT "case", host, count(*) AS n, median(wall_ms), median(cpu_ms),
       median(peak_bytes) / 1048576 AS peak_mib
FROM read_csv('evals/results/host-linux-c93a815.csv')
GROUP BY ALL ORDER BY 1, 2;
```

## Paired Linux measurements — `c93a815`

[540 raw samples](results/host-linux-c93a815.csv) across 27 workloads. Both hosts
use the same seven workers, including the Blood worker at this revision. The
measurements precede later changes to the branch. On this machine Blood was
faster for editor replay and the four-session ACP scenario, while Rust was
faster for listing worktrees and for the complete terminal start/quit cycle.
The C++ worker dominates both hosts' results. This is not feature parity.

Bazel 9.4.0, Linux x86-64 (Intel i9-12900H), 12 jobs. One sequential
`-c opt` build per GUI-capable host, fresh output bases, no local or remote
action caches. Blood includes the compiler bootstrap. Both exclude worker
builds. Downloads and OS page caches may be warm. Host source counts include
comments, blank lines and colocated tests in Rust `src/**/*.rs` and
`gui/src/**/*.rs`, versus Blood `blood/*.blood`. They exclude build drivers,
workers, third-party packages and external integration suites.

| Build | Rust | Blood |
|---|---:|---:|
| Host bytes | 89,857,032 | 29,367,360 |
| Stripped host bytes | 89,857,024 | 29,367,352 |
| Wall seconds | 252.14 | 252.85 |
| User + system CPU seconds | 3,370.57 | 1,391.62 |
| Max individual RSS (KiB) | 2,825,652 | 8,336,816 |
| Physical lines | 72,569 | 34,465 |

The builds finished within a second of each other. Blood's stripped host was
67% smaller and its build consumed 59% less CPU time, but peak individual
build-process RSS was **2.95×** Rust's. These figures describe these two
binaries, not the complete distribution or the languages in general.

**Terminal:** median time to the first untrusted-folder frame was 55.53 ms
in Rust and 31.90 ms in Blood. Including quit, Rust finished first. Over a
separate two-second idle sample, median CPU time was 0.94 / 8.95 ms, median
charged memory at the end was 4.99 / 3.94 MiB and the terminal received
3,978 / 0 additional bytes. This interval starts at that first frame, so it
can include startup work. Both hosts registered peers.

Each cell below is **Rust / Blood**. Values are medians except p90. A fresh
cgroup per trial accounts for the entire process tree. Peak charged memory
includes file and kernel charges, may omit shared pages and **is not RSS**.
One excluded warm-up pair followed by ten alternating pairs per workload.
Same workers and fixtures; no WAN, live login, inference or GPU timing.

| Workload | Wall ms | p90 ms | CPU ms | Peak charged MiB |
|---|---:|---:|---:|---:|
| empty-list | 3.05 / 2.86 | 3.79 / 2.96 | 5.68 / 2.76 | 3.77 / 1.44 |
| list-256 | 5.37 / 4.72 | 6.43 / 4.81 | 7.79 / 4.33 | 3.71 / 1.62 |
| export-md | 5.48 / 5.53 | 5.98 / 6.16 | 7.65 / 5.28 | 4.61 / 3.60 |
| export-html | 5.67 / 5.50 | 6.38 / 5.87 | 8.40 / 5.32 | 4.81 / 3.71 |
| mcp-100 | 30.01 / 26.26 | 39.55 / 30.00 | 22.45 / 12.02 | 7.49 / 5.10 |
| discovery | 3.64 / 2.98 | 3.71 / 3.55 | 6.01 / 2.85 | 3.45 / 1.64 |
| search | 6.38 / 4.07 | 6.96 / 4.35 | 8.10 / 5.43 | 4.85 / 2.72 |
| worktree | 3.87 / 5.40 | 4.74 / 5.84 | 6.78 / 5.23 | 3.77 / 1.65 |
| tui | 60.79 / 84.50 | 67.45 / 90.20 | 39.06 / 13.39 | 7.37 / 4.79 |
| idle | 2081.17 / 2057.94 | 2086.16 / 2061.64 | 38.97 / 23.35 | 7.34 / 4.70 |
| undo | 201.66 / 188.83 | 222.05 / 191.73 | 179.71 / 129.74 | 13.67 / 12.20 |
| worktree-add | 74.87 / 76.60 | 79.29 / 85.65 | 45.11 / 44.84 | 13.08 / 11.62 |
| acp-list | 25.45 / 10.68 | 34.05 / 21.55 | 26.33 / 5.07 | 6.19 / 2.00 |
| acp-load | 59.82 / 38.90 | 62.95 / 42.24 | 46.09 / 13.59 | 6.60 / 3.65 |
| acp-1 | 57.36 / 34.16 | 62.12 / 38.65 | 32.00 / 9.74 | 7.16 / 3.79 |
| acp-4 | 124.98 / 89.03 | 130.87 / 95.65 | 81.86 / 35.94 | 13.11 / 12.67 |
| snapshot | 149.53 / 134.93 | 174.60 / 143.29 | 120.50 / 107.64 | 11.44 / 10.76 |
| text | 31.98 / 9.99 | 43.43 / 23.65 | 26.27 / 4.00 | 6.53 / 1.80 |
| large | 40.20 / 9.18 | 52.47 / 19.75 | 26.56 / 4.86 | 6.73 / 2.67 |
| bash | 58.88 / 35.70 | 65.75 / 40.99 | 40.25 / 21.33 | 8.03 / 6.76 |
| starlark | 82.25 / 51.31 | 95.36 / 62.37 | 64.06 / 39.13 | 7.28 / 4.74 |
| javascript | 61.11 / 36.19 | 69.25 / 38.57 | 38.08 / 14.62 | 7.18 / 5.76 |
| ocaml | 248.89 / 216.47 | 255.09 / 223.09 | 214.16 / 191.09 | 30.13 / 29.55 |
| sql | 135.23 / 106.76 | 139.51 / 128.49 | 118.76 / 94.34 | 11.70 / 10.53 |
| cpp | 6326.38 / 6308.71 | 6511.42 / 6456.20 | 6297.16 / 6289.86 | 46.72 / 45.64 |
| blood | 76.36 / 50.36 | 80.37 / 58.66 | 58.84 / 35.09 | 7.09 / 4.65 |
| js-10 | 115.62 / 35.69 | 118.61 / 41.20 | 70.41 / 20.28 | 7.46 / 6.41 |

## First baseline (216fe22)

Ubuntu 22.04.5, kernel 6.8.0-163-generic, Intel i9-12900H, 20 logical CPUs,
31 GiB usable RAM. Physical lines are newline counts, including comments,
blank lines and colocated tests: Rust `src/**/*.rs` + `gui/src/**/*.rs`,
Blood `blood/*.blood`. Excludes dependencies, workers, integration suites,
packaging and build tools. Missing features and different test coverage make
this a scope indicator, not an implementation-efficiency metric.

| Build | Rust | Blood |
|---|---:|---:|
| Host bytes | 124,543,320 | 22,409,432 |
| Stripped host bytes | 89,851,648 | 22,409,424 |
| Wall seconds | 253.63 | 203.70 |
| User + system CPU seconds | 3,436.80 | 781.43 |
| Max individual RSS (KiB) | 2,772,412 | 8,266,732 |
| Physical lines | 72,354 | 14,086 |

Each cell below is **Rust / Blood**. Values are medians except for p90.

| Workload | Wall ms | p90 ms | CPU ms | Peak charged MiB |
|---|---:|---:|---:|---:|
| empty-list | 3.79 / 2.69 | 3.88 / 2.84 | 5.94 / 2.54 | 3.52 / 1.44 |
| list-256 | 5.33 / 4.52 | 6.69 / 4.75 | 7.74 / 4.12 | 3.82 / 1.69 |
| export-md | 5.54 / 5.43 | 6.29 / 5.98 | 7.98 / 5.28 | 4.71 / 3.53 |
| export-html | 5.67 / 5.55 | 6.63 / 7.08 | 8.00 / 5.25 | 4.83 / 3.68 |
| mcp-100 | 31.43 / 25.76 | 37.04 / 31.62 | 22.27 / 12.34 | 7.65 / 5.05 |
| discovery | 3.64 / 3.16 | 3.97 / 3.40 | 5.66 / 2.92 | 3.42 / 1.38 |
| search | 6.06 / 3.84 | 6.29 / 4.28 | 7.66 / 5.18 | 4.74 / 2.53 |
| worktree | 4.21 / 5.68 | 4.61 / 6.23 | 6.36 / 5.36 | 3.66 / 1.41 |
| tui | 51.82 / 8.29 | 60.83 / 18.44 | 35.34 / 4.08 | 7.14 / 1.99 |
| acp-list | 26.40 / 10.59 | 42.09 / 18.96 | 26.25 / 4.50 | 6.72 / 2.00 |
| text | 33.99 / 8.91 | 43.10 / 20.41 | 24.47 / 3.69 | 6.90 / 1.78 |
| large | 33.69 / 9.70 | 41.52 / 21.30 | 24.68 / 4.52 | 6.73 / 2.65 |
| bash | 60.81 / 39.64 | 67.17 / 42.38 | 38.63 / 21.15 | 8.17 / 6.50 |
| starlark | 83.02 / 58.88 | 89.41 / 62.53 | 62.54 / 38.56 | 6.88 / 4.62 |
| javascript | 59.58 / 34.03 | 64.73 / 39.83 | 38.68 / 13.90 | 6.97 / 5.60 |
| ocaml | 243.56 / 221.84 | 247.54 / 226.70 | 213.65 / 191.24 | 29.97 / 28.89 |
| sql | 141.97 / 125.49 | 191.19 / 147.68 | 125.57 / 95.45 | 11.04 / 10.11 |
| cpp | 6374.85 / 6241.15 | 6794.09 / 6928.45 | 6344.20 / 6240.08 | 46.69 / 45.37 |
| js-10 | 127.44 / 42.12 | 169.58 / 44.68 | 72.86 / 20.81 | 7.03 / 5.93 |
