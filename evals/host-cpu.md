# Active turns and tool CPU on Linux

Freehands [9f49e69](https://github.com/zachgrayio/freehands/commit/9f49e69) vs the Rust reference from the same checkout. See the [raw 880 process launches](results/host-linux-9f49e69.csv) and [earlier host measurements](host-benchmarks.md). **CPU time is work performed, not CPU utilization or elapsed time.**

## Where the gap comes from

On the **original 27 workloads**, Blood had lower median total CPU on **19**, lower median elapsed time on **17**, and lower median peak cgroup memory on **20**. All eight CPU losses were solo tool invocations. Blood takes a private baseline before the first command even in solo `exec`; the Rust CLI skips it unless peered. That matters especially on a first invocation in a new profile. A text-only request avoids this cost in both hosts.

- **Peering enabled, snapshots verified:** Blood used less CPU and time in all eight cases. The median of the eight per-case CPU reductions was **23.5%**. For ten JavaScript calls the totals were 162 vs 111 ms CPU and 215 vs 143 ms elapsed (Rust vs Blood).
- **No snapshots on either side:** Blood used less CPU and time in all eight cases, with a median CPU reduction of **19.7%**. This is a diagnostic control, not a recommendation to turn off undo. Neither control replaces the default scores.
- **Default solo:** the seven single-call cases cost Blood an extra 19–26 ms elapsed, 25–31 ms CPU. With ten persistent JavaScript calls, Blood finished 4 ms earlier but still spent 23 ms more CPU. The remaining wall-time losses outside solo tools were worktree creation (+2.6 ms), Markdown export (+0.32 ms) and empty worktree listing (+0.24 ms). Blood used less CPU in each; with 256 session records, worktree listing also finished sooner (7.32 vs 9.73 ms).
- **Waiting for input:** Blood reached the visible Send control in 44.6 ms vs 52.8 ms for Rust. In a separate two-second idle interval, Blood used **0.381 ms** CPU vs Rust's **0.930 ms**. The [pre-change Blood control](results/host-linux-768a0ca.csv) used 3.805 ms (five measured runs, same default behavior). The observer still follows HEAD replacement in the main and linked worktrees.

## Active sessions

[Raw active samples](results/live-cpu-linux-9f49e69.csv). Time is measured between submitting the first prompt and receiving the final answer, **not** after the agent goes idle. Entries are independent medians of three runs. End and peak are host RSS in MiB (peak is the process lifetime high-water mark, including startup). Tree CPU includes the host itself.

| Workload | Implementation | Elapsed ms | Host CPU ms | Tree CPU ms | End MiB | Peak MiB |
|---|---|---:|---:|---:|---:|---:|
| TUI, 200 calls | Rust | 6050 | 2520 | 5462.3 | 45.3 | 45.3 |
| TUI, 200 calls | Blood before | 7340 | 3010 | 7593.5 | 32.3 | 39.4 |
| TUI, 200 calls | Blood now | 4977 | 1560 | 5248.9 | 32.2 | 34.5 |
| TUI, 200 high-entropy results | Rust | 8844 | 2600 | 8237.9 | 45.4 | 45.4 |
| TUI, 200 high-entropy results | Blood before | 9759 | 3040 | 10004.4 | 36.9 | 44.2 |
| TUI, 200 high-entropy results | Blood now | 7658 | 1590 | 7927.2 | 37.2 | 39.6 |
| TUI, 8 MiB context | Rust | 752 | 420 | 622.3 | 59.2 | 62.3 |
| TUI, 8 MiB context | Blood before | 815 | 580 | 821.6 | 31.9 | 47.1 |
| TUI, 8 MiB context | Blood now | 553 | 340 | 555.6 | 31.7 | 46.7 |
| TUI, 200 calls, login disabled | Rust | 3704 | 2430 | 3196.7 | 45.3 | 45.3 |
| TUI, 200 calls, login disabled | Blood now | 2847 | 1490 | 2982.9 | 32.4 | 34.9 |
| Desktop, 200 calls | Rust | 7124 | 3660 | 7058.5 | 237.8 | 237.8 |
| Desktop, 200 calls | Blood before | 7484 | 3290 | 7886.9 | 189.5 | 192.0 |
| Desktop, 200 calls | Blood now | 5121 | 1650 | 5338.7 | 185.6 | 187.6 |

On the 3684×2032 desktop, the change cut median host CPU by 50% and elapsed time by 32% from the earlier Blood release build. Compared with Rust, Blood used 55% less host CPU, 24% less whole-tree CPU and finished 28% sooner. These calls are intentionally short; network-bound work will see much less benefit.

For the 200-call TUI, Blood host CPU fell 48% from the earlier Blood implementation and was 38% below Rust. Whole-tree CPU was just 4% below Rust. Worker and OS work matters: even after the improvements Blood used **more kernel time** than Rust (3.25 vs 3.00 CPU seconds for 200 calls), and still launches one Git process for a clean start. The base64 case also includes 200 Python launches in each trial.

On this machine, tracing the default shell showed 201 launches **each** of Flatpak and locale-check for 200 Bash calls and one profile probe. Both implementations use the same worker. The existing Unix option `FREEHANDS_NOTEBOOK_LOGIN=0` now skips login profiles for individual Bash calls as well as the host's startup probe. This preserves one fresh shell per command and still honors `BASH_ENV`. Keep the default if you need profile setup. Blood completed this 200-call case in 2.85 s with login disabled vs 4.98 s by default. The timing difference is system-specific, not an intrinsic speedup from changing host languages.

## Warm keyboard latency

[3,840 raw key samples](results/viewport-linux-9f49e69.csv). The 120×40 PTY probe alternates host order over four rounds, sends distinct two-cell glyphs and verifies each appears in the draft, with echo off. Each row aggregates 640 measured keys per host after dropping eight warm-ups per run. Times below are microseconds **Rust / Blood**, from key write to glyph bytes, not GPU paint. Blood had lower median and tail latency at all three sizes. Its 1,000-turn median was higher than at 100 turns in this run, so this is not evidence of perfectly flat cost.

| Saved turns | Median | p95 | p99 |
|---:|---:|---:|---:|
| 1 | 443.5 / 278.8 | 754.3 / 550.1 | 809.1 / 706.8 |
| 100 | 507.5 / 278.0 | 753.2 / 547.7 | 835.0 / 579.5 |
| 1,000 | 507.7 / 425.9 | 762.2 / 690.2 | 984.8 / 775.9 |

## Complete process matrix

All columns are **Rust / Blood** medians. The median user and kernel components need not sum to the median total. Peak is MiB charged to the cgroup. The row called `large` in this process probe is the streamed-answer case, not the 8 MiB live history probe above.

| Case | Wall ms | CPU ms | User ms | Kernel ms | Peak MiB |
|---|---:|---:|---:|---:|---:|
| `empty-list` | 3.67 / 2.72 | 5.78 / 2.51 | 0.32 / 0.00 | 5.36 / 2.49 | 3.45 / 1.53 |
| `list-256` | 7.32 / 4.80 | 9.57 / 4.34 | 2.54 / 1.06 | 6.92 / 3.32 | 3.55 / 1.53 |
| `export-md` | 5.94 / 6.26 | 8.39 / 6.10 | 2.52 / 2.22 | 5.42 / 3.80 | 4.52 / 3.02 |
| `export-html` | 6.20 / 5.51 | 8.54 / 5.28 | 4.69 / 2.13 | 4.09 / 3.24 | 4.91 / 3.13 |
| `mcp-100` | 33.50 / 26.98 | 21.94 / 12.00 | 12.26 / 8.20 | 9.72 / 4.21 | 7.83 / 5.12 |
| `discovery` | 3.72 / 3.35 | 5.92 / 3.08 | 1.73 / 0.47 | 4.05 / 2.60 | 3.30 / 1.61 |
| `search` | 6.08 / 4.20 | 8.11 / 5.69 | 2.98 / 1.91 | 5.13 / 3.92 | 4.76 / 2.54 |
| `worktree` | 4.85 / 5.08 | 7.06 / 4.91 | 1.55 / 2.40 | 5.48 / 2.40 | 3.54 / 1.59 |
| `tui` | 59.07 / 48.08 | 36.19 / 26.19 | 13.90 / 13.52 | 22.98 / 13.61 | 7.62 / 5.05 |
| `idle` | 2077.12 / 2069.37 | 39.02 / 28.00 | 16.45 / 11.79 | 22.26 / 16.11 | 7.29 / 4.82 |
| `undo` | 205.14 / 140.86 | 188.94 / 120.47 | 67.85 / 53.27 | 121.56 / 66.97 | 13.37 / 12.27 |
| `worktree-add` | 81.16 / 83.77 | 54.50 / 53.95 | 22.36 / 23.19 | 31.12 / 28.70 | 13.66 / 11.61 |
| `acp-list` | 41.79 / 34.38 | 27.80 / 18.55 | 9.98 / 7.69 | 18.74 / 10.99 | 6.84 / 4.83 |
| `acp-load` | 57.20 / 51.63 | 44.70 / 37.80 | 20.53 / 15.64 | 24.06 / 21.63 | 7.09 / 5.57 |
| `acp-1` | 56.71 / 43.83 | 33.52 / 23.28 | 14.62 / 11.07 | 18.30 / 12.07 | 6.67 / 5.27 |
| `acp-4` | 130.52 / 113.54 | 86.30 / 70.01 | 50.50 / 42.03 | 35.25 / 29.13 | 12.82 / 11.67 |
| `snapshot` | 151.88 / 123.20 | 123.33 / 100.42 | 51.10 / 42.27 | 72.66 / 59.28 | 12.21 / 10.94 |
| `text` | 44.53 / 31.29 | 27.49 / 17.55 | 10.52 / 6.90 | 17.19 / 10.34 | 6.82 / 4.82 |
| `large` | 45.71 / 28.28 | 27.53 / 17.07 | 11.92 / 8.06 | 15.84 / 9.20 | 6.82 / 5.02 |
| `bash` | 64.04 / 86.97 | 42.26 / 73.50 | 16.79 / 32.08 | 25.52 / 42.44 | 7.84 / 8.78 |
| `starlark` | 63.01 / 81.86 | 39.81 / 66.76 | 15.27 / 29.84 | 25.45 / 37.01 | 6.69 / 6.86 |
| `javascript` | 59.55 / 78.61 | 39.10 / 64.54 | 15.18 / 26.90 | 24.33 / 36.82 | 7.20 / 7.83 |
| `ocaml` | 238.26 / 264.68 | 218.89 / 249.30 | 179.08 / 193.51 | 40.41 / 52.67 | 29.97 / 31.18 |
| `sql` | 69.22 / 92.72 | 51.89 / 80.55 | 24.41 / 36.66 | 26.74 / 43.78 | 11.07 / 12.54 |
| `cpp` | 371.48 / 397.41 | 344.65 / 372.98 | 295.69 / 309.66 | 49.86 / 64.80 | 46.12 / 47.42 |
| `blood` | 59.19 / 79.67 | 41.50 / 66.14 | 17.11 / 31.42 | 24.08 / 35.51 | 7.10 / 6.99 |
| `js-10` | 119.15 / 115.15 | 70.19 / 93.39 | 20.74 / 38.06 | 50.60 / 56.52 | 7.44 / 8.90 |
| `peer-bash` | 140.35 / 111.85 | 112.06 / 86.17 | 45.56 / 39.22 | 66.98 / 48.53 | 12.12 / 10.92 |
| `peer-starlark` | 139.46 / 108.32 | 112.78 / 80.51 | 43.28 / 36.91 | 69.28 / 43.81 | 11.10 / 8.97 |
| `peer-javascript` | 146.84 / 109.19 | 110.26 / 80.02 | 41.39 / 35.70 | 68.64 / 44.09 | 12.10 / 10.08 |
| `peer-ocaml` | 332.07 / 288.69 | 286.03 / 255.23 | 209.14 / 197.84 | 77.84 / 57.71 | 35.04 / 33.26 |
| `peer-sql` | 146.71 / 116.78 | 118.76 / 93.51 | 48.78 / 44.67 | 71.24 / 47.29 | 16.18 / 14.66 |
| `peer-cpp` | 460.32 / 422.30 | 417.35 / 385.56 | 326.60 / 315.45 | 90.03 / 68.98 | 51.17 / 49.37 |
| `peer-blood` | 143.11 / 112.52 | 114.24 / 86.98 | 47.23 / 44.53 | 67.48 / 41.69 | 10.58 / 9.17 |
| `peer-js-10` | 215.46 / 143.10 | 161.92 / 110.86 | 59.39 / 43.78 | 101.63 / 68.02 | 12.47 / 10.90 |
| `no-snapshot-bash` | 65.51 / 47.70 | 43.45 / 35.15 | 17.88 / 14.42 | 26.82 / 21.87 | 7.58 / 6.74 |
| `no-snapshot-starlark` | 65.38 / 43.52 | 40.53 / 28.93 | 17.37 / 11.27 | 22.87 / 17.28 | 6.74 / 5.20 |
| `no-snapshot-javascript` | 62.15 / 47.52 | 37.79 / 26.71 | 12.57 / 10.97 | 25.19 / 16.27 | 7.27 / 5.92 |
| `no-snapshot-ocaml` | 251.71 / 233.78 | 217.43 / 205.06 | 180.77 / 175.21 | 37.62 / 29.54 | 30.20 / 29.35 |
| `no-snapshot-sql` | 69.05 / 57.00 | 51.34 / 41.92 | 22.47 / 21.64 | 27.43 / 20.06 | 11.59 / 10.52 |
| `no-snapshot-cpp` | 377.82 / 365.13 | 345.01 / 333.97 | 294.27 / 296.61 | 49.80 / 39.45 | 46.23 / 45.32 |
| `no-snapshot-blood` | 68.64 / 48.05 | 45.44 / 36.21 | 19.35 / 17.98 | 24.60 / 17.96 | 7.04 / 4.94 |
| `no-snapshot-js-10` | 125.42 / 54.79 | 73.05 / 33.67 | 21.79 / 12.76 | 52.13 / 21.23 | 7.13 / 6.45 |
| `worktree-256` | 9.73 / 7.32 | 12.00 / 6.88 | 3.35 / 2.21 | 8.47 / 5.10 | 3.57 / 1.69 |

### Method and scope

- Optimized Linux x86-64 hosts (Bazel `-c opt`, Intel Core i9-12900H). Both hosts ran on the same machine with identical workers, descriptors, Clang resources and the same local Responses fixture. The original 27-case control was run before the change with the original default-login Bash worker; both builds in the final matrix and all live trials share the updated worker. This is a model **transport** benchmark, not model reasoning speed or network latency. No external service or user session needed.
- Cold application process, warm Linux filesystem cache. Discard one warm-up pair, then ten alternating pairs per case. A fresh cgroup contains the host and every child, including Git, worker launchers, shells and interpreters. `cpu.stat` is cumulative user + kernel time across cores; it can exceed elapsed time. `memory.peak` includes charged file cache, not just RSS. The harness and loopback model are outside. An idle row includes startup, two seconds idle, and shutdown; `idle_cpu_ms` isolates just the two seconds. Medians are not significance tests. A sub-millisecond difference can reverse on another run.
- The default 27 cases preserve the previous harness's startup behavior. Eight `peer-*` controls require a completed private checkpoint from **both** applications. Eight `no-snapshot-*` controls set `FREEHANDS_NO_SNAPSHOTS=1` and verify absence of `snapshots.json`. Each uses the same tool payloads as the originals (Bash uses its peered action form), including a persistent JavaScript notebook with ten round trips. Every tool result is checked, not just process exit. `worktree-256` adds a checkout with 256 session records.
- Live measurements start after resume, not at process creation. Two completed SELF turns with 100 Bash calls per turn (512 KiB initial context, 18,000 output characters/call; either zero-padded or deterministic high-entropy base64) or five calls per turn (8 MiB initial context). The model checks each call ID and output. Three runs per host, rotating order. The before control is the optimized Blood executable at `768a0ca` using the **same workers**. The explicit login opt-out is a separate experiment, not part of the default comparison.
- In live rows, `host_cpu_ms` is the delta of `/proc/PID/stat` user + system ticks across host threads (10 ms resolution here). `tree_cpu_ms` is the corresponding whole-cgroup interval. The PTY ends at the second visible reply marker. The X11 probe sends input only to its own window; it ends on journal completion, not scanout. This measures CPU, not GPU time. Do not subtract the two different UI probes to estimate GPU cost.

### What the profiles showed

Linux `perf` samples of the optimized host showed repeated full transcript hashing and formatting. SELF now appends paired items using a turn-local canonical JSON buffer (at most 12 MiB of retained serialized content) and a running digest before the array suffix. The host still checks **all** on-disk bytes before publication, rejects cross-batch duplicate call IDs and uses both atomic renames. Edits, compaction, rollback and leaving the turn discard the cache. Whole-file writes still cost O(history size); this is not an append-only log.

`strace -f -e execve` on a separate 200-command replay **in an empty checkout with no ignored artifacts** counted **811 → 211** successful Git launches (Rust: 21). A clean boundary now writes the immutable commit with Blood Git, advances the private ref through Git's compare-and-swap, and reuses that start for its unchanged end only when no other commit intervened. Git remains responsible for staging changed files and ambiguous cases. Rust uses libgit2 for more of this path. The new checkout listener parks on Linux inotify and an explicit cancellation handle; the prior timed wait repeatedly opened `/proc/self/fdinfo` while idle. Worktree listing also reads one session inventory instead of rescanning it per checkout.

### Reproduce

Use the build procedure in [host-benchmarks.md](host-benchmarks.md#reproduce) to prepare `out` and the worker tree. Pass `--controls` to `evals/host_bench.py` to collect all 44 cases. For the live probes put both named binaries alongside the worker set, in a fresh directory:

```sh
bundle="$out/live"
mkdir "$bundle"
cp "$out"/{rust,blood} "$bundle/"
ln -s "$PWD"/bazel-bin/src/bin/{freehands_*,code_modes,optional_code_modes,clang_resources} "$bundle/"
uv venv --python 3.12 "$out/live-env"
uv pip install --python "$out/live-env/bin/python" websockets==15.0.1 pyte==0.8.2
probe() {
  systemd-run --user --wait --pipe --collect -p Delegate=yes -p RuntimeMaxSec=900 \
    --working-directory="$PWD" --setenv="PYTHONPATH=$PWD/evals" \
    "$out/live-env/bin/python" tools/viewport-probe/memory.py \
    "$bundle/rust" "$bundle/blood" --runs 3 --cpu "$@"
}
probe
probe --cases cells --no-login
probe --cases artifacts --no-login  # ignored build/cache directories, same model and commands
probe --cases cells --desktop  # local X11 session with xdotool and room for 3684×2032
"$out/live-env/bin/python" tools/viewport-probe/latency.py "$bundle/rust" "$bundle/blood"
```

For a three-way comparison, supply the previous host beside the same workers as `--baseline PATH`. The cgroup must be delegated to a fresh user unit for each invocation. GUI runs require the normal display environment in the user service manager.
