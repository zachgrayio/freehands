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
FROM read_csv('evals/results/host-linux-216fe22.csv')
GROUP BY ALL ORDER BY 1, 2;
```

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
