# Conversation rendering & UI comparison

## Recorded comparison (Rust vs Blood)

94 scripted terminal states run on both hosts at 80×24, 100×30, and 140×42 (Linux, Midnight theme, real workers, no value masking). Download and extract [terminal-comparison.zip](../../docs/images/blood/terminal-comparison.zip) to inspect side-by-side (`index.html`, `frames.csv`).

| Geometry | Identical characters | Identical characters & styles | Median style-diff cells |
| --- | ---: | ---: | ---: |
| 80×24 | 63 / 94 | 19 / 94 | 12.5 |
| 100×30 | 65 / 94 | 20 / 94 | 9.5 |
| 140×42 | 63 / 94 | 15 / 94 | 12 |

Chat, slash tray, Settings, worktree actions, peer activity, and open process trees matched text across all three geometries. Remaining differences come from Blood's extra Phosphor Red theme entry, provider label separators, compact path truncation, draft checking, syntax/cursor styles, and live FPS/timing fields.

Matched 1344×756 desktop captures (Midnight theme, software Vulkan):

| Rust | Blood |
| --- | --- |
| ![Rust chooser](../../docs/images/blood/rust-chooser.png) | ![Blood chooser](../../docs/images/blood/chooser.png) |
| ![Rust chat](../../docs/images/blood/rust-chat.png) | ![Blood chat](../../docs/images/blood/midnight.png) |

## Keyboard editing audit

20 editing sequences × 3 geometries ([keyboard-comparison.zip](../../docs/images/blood/keyboard-comparison.zip)): 48/60 pairs matched all text once the live FPS badge is excluded. The four differing sequences per size are `draft_cut` (isolated Rust has no clipboard; Blood emits OSC 52), `draft_lines` and `draft_shift` (Blood keeps combining marks attached to the base character), and `sheet_undo` (async syntax-check label).

## Paired PTY input latency

Warm key-to-PTY latency on Linux (`-c opt`, 120×40, Midnight, Starlark + SQL dock, 160 double-width keys × 4 alternating rounds = 640 samples per host and history length; [raw CSV](../../evals/results/viewport-linux-6f37078.csv)). Measures warm typing only, not first layout, scrolling, or GPU presentation.

| Saved turns | Rust median (µs) | Rust p95 (µs) | Blood median (µs) | Blood p95 (µs) |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 502 | 807 | 289 | 608 |
| 100 | 539 | 773 | 270 | 528 |
| 1,000 | 510 | 808 | 286 | 567 |

Neither host degraded across 1 → 1,000 turns, confirming viewport virtualization holds warm typing constant with history size. Per-process variance was wide (at 1,000 turns Rust round medians spanned 186–695 µs vs Blood 268–299 µs).

## Reproduce captures & latency

```sh
bazel build -c opt //src/bin:freehands //:freehands
python3 -m venv /tmp/fh-vt
/tmp/fh-vt/bin/pip install pyte==0.8.2 websockets==15.0.1

# Visual atlas (pass --sizes 100x30 --states chat,slash,settings for a subset)
/tmp/fh-vt/bin/python tools/viewport-probe/compare.py \
  bazel-bin/src/bin/freehands bazel-bin/src/bin/freehands-blood.exe \
  /tmp/fh-frames > /tmp/fh-screens.csv
python3 tools/viewport-probe/atlas.py /tmp/fh-frames

# Warm PTY input latency
/tmp/fh-vt/bin/python tools/viewport-probe/latency.py \
  bazel-bin/src/bin/freehands bazel-bin/src/bin/freehands-blood.exe > /tmp/fh-keys.csv
```

## Rust reference renderer

Run the [integrated renderer benchmark](../../src/bin/freehands/ui/chat/feed/render/tests.rs) with Bazel (append `_windows` on Windows):

```sh
bazel test -c opt //src/bin:cli_test --test_arg=--ignored --test_arg=viewport_speed --test_arg=--nocapture --test_output=all
```

## Historical probe (commit 948bf8d)

Preserves the earlier Cargo A/B probe used to evaluate viewport cell caching before virtualization (`Feed::draw`, Ratatui `TestBackend`, 120×40, 1,000 synthetic pages, 160 warm frames):

| Platform / variant | Static | Line scroll | Page | Append | Offscreen append | Mixed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows — Baseline (µs) | 104.0 | 106.7 | 106.1 | 105.1 | 106.7 | 41.2 |
| Windows — Cells cache (µs) | 17.8 | 28.0 | 144.8 | 26.0 | 19.8 | 13.0 |
| Debian WSL2 — Baseline (system, µs) | 84.6 | 88.1 | 88.5 | 81.4 | — | — |
| Debian WSL2 — Cells cache (system, µs) | 18.2 | 26.5 | 127.9 | 24.8 | — | — |
| Debian WSL2 — Cells cache (jemalloc, µs) | 17.3 | 25.4 | 125.2 | 24.4 | — | — |

Caching rendered cells cut static redraw allocations on Windows from 180 allocations + 220 reallocations to zero, trading higher miss cost on full-page jumps.
