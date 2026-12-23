# Conversation rendering performance

## Current renderer

Run the [integrated renderer benchmark](../../src/bin/freehands/ui/chat/feed/render/tests.rs) from the repository root with Bazel (on Windows, use `//src/bin:cli_test_windows`):

```sh
bazel test -c opt //src/bin:cli_test --test_arg=--ignored --test_arg=viewport_speed --test_arg=--nocapture --test_output=all
```

## Historical probe (commit 948bf8d)

This directory preserves the earlier Cargo-based A/B probe used to evaluate viewport cell caching before virtualization. It checks out commit `948bf8d` into a temporary directory, patches only that copy, and measures `Feed::draw` on Ratatui's `TestBackend` (120×40 viewport, 1,000 synthetic wrapped pages, 160 warm frames per case) without API calls or a real terminal.

Run from a full Git clone containing `948bf8d` on Windows (Git Bash) or Linux:

```sh
bash tools/viewport-probe/run.sh check system counts
bash tools/viewport-probe/run.sh jemalloc     # Linux only
bash tools/viewport-probe/run.sh repeat       # five trials at 1,000 pages
```

Outputs are written under `target/viewport-probe/{Windows,Linux}/`. Restrict runs with `PROBE_MODES`, `PROBE_SIZES` and `COUNT_SIZES`.

### Reference measurements (1,000 pages, µs per feed draw)

| Platform / variant | Static | Line scroll | Page | Append | Offscreen append | Mixed |
|---|---:|---:|---:|---:|---:|---:|
| Windows — Baseline | 104.0 | 106.7 | 106.1 | 105.1 | 106.7 | 41.2 |
| Windows — Cells cache | 17.8 | 28.0 | 144.8 | 26.0 | 19.8 | 13.0 |
| Debian WSL2 — Baseline (system) | 84.6 | 88.1 | 88.5 | 81.4 | — | — |
| Debian WSL2 — Cells cache (system) | 18.2 | 26.5 | 127.9 | 24.8 | — | — |
| Debian WSL2 — Cells cache (jemalloc) | 17.3 | 25.4 | 125.2 | 24.4 | — | — |

Caching rendered cells cut static redraw allocations on Windows from 180 allocations + 220 reallocations to zero (10 + 10 on mixed screens vs 160 + 75), trading higher miss cost on full-page jumps.
