# Conversation rendering performance

## Compare Rust and Blood terminal frames

`compare.py` opens both real binaries on controlling PTYs. It creates disposable
profiles at the **same path** for each pair, seeds one SELF conversation and a
Git workspace, selects Midnight and the same providers, and confines requests to
loopback. Most cases don't need a model. The `LIVE` cases use a local WebSocket
fixture; worksheets run the real packaged workers. No account or personal
session is needed.

On Linux, from the repository root:

```sh
bazel build //src/bin:freehands //:freehands
python3 -m venv /tmp/fh-vt
/tmp/fh-vt/bin/pip install pyte==0.8.2 websockets==15.0.1
/tmp/fh-vt/bin/python tools/viewport-probe/compare.py \
  bazel-bin/src/bin/freehands bazel-bin/src/bin/freehands-blood.exe \
  /tmp/fh-frames > /tmp/fh-screens.csv
python3 tools/viewport-probe/atlas.py /tmp/fh-frames
xdg-open /tmp/fh-frames/index.html
# Or compare text without a browser:
diff -u /tmp/fh-frames/{rust,blood}/100x30/slash.txt
```

The offline atlas renders each saved grid next to the other host, or vertically
with **Stack**. The state selector sets a bookmarkable URL fragment, e.g.
`#100x30/recorded_open`. **Highlight** marks different characters in red and
remaining paint differences in yellow. The browser approximates your terminal
font; the per-cell JSON, not the HTML, is the source of truth. Use a fresh
output directory for each run: the atlas includes all pairs in the directory.
Do not serve or publish captures of private sessions.

Useful subsets (`--states` accepts a comma-separated list):

- `trust,new,resume,chat,slash,slash_next,search,multiline,picker,cell`
- `settings,settings_tool,settings_auto,settings_map,settings_json,settings_discard`
- `sheet_draft,sheet_error,sheet_table,sheet_binding,sheet_fold,sheet_pop,sheet_history`
- `recorded_processes,recorded_open,recorded_cpu,recorded_active,recorded_children`
- `viewer_document,viewer_end,viewer_link,viewer_back`
- `waiting,streaming,queued,busy_context,timings,tool_tree,tool_expanded,tool_group`

Use `--sizes 100x30 --states chat,slash,settings,sheet` for a short pass. The
full matrix uses 80×24, 100×30 and 140×42. See `CASES` for the input sequence
of each state. Each capture saves the raw byte stream (`.ansi`), visible rows
(`.txt`) and per-cell text, foreground, background and attributes (`.json`).
The CSV reports separate counts for character and style differences. The last
column omits foreground/weight differences on blank cells without decorations;
it still compares background fills. The recorder handles scroll regions and
SU/SD, so moved rows are not mistaken for remnants of a previous frame.

This is a **manual diagnostic**, not a pass/fail oracle. It samples after output
quiets, doesn't express every interactive state, and doesn't normalize timestamps,
FPS, platform labels, or Blood's extra Phosphor Red theme. Inspect both grids:
matching text doesn't imply matching colors, hit targets or transitions. Use
`//tests:protocol` and `//tests:blood_protocol` for synchronized interactions,
including selecting Settings, submitting via the physical Send label, and
changing pages in a running worksheet. The capture dependencies are not part of
the release or test runtime.

### Blood layout checks

`bazel test //blood:test` covers warm layout reuse and navigation in
[`chat_flow_tests.blood`](../../blood/chat_flow_tests.blood). It counts logical
rows measured rather than imposing timing thresholds. It exercises a 1,000-page
conversation, 160 warm frames, streaming, width changes, scrolling to the first
page and back, and folded tools. The renderer owns a width-specific window of
wrapped rows, hit regions, style runs and media positions. Typing reuses that
layout; a change to the final assistant message invalidates its tail. Jumping
into history, expanding cells or changing width can rebuild the window. These
checks do not measure allocations or establish equivalent performance to the
Ratatui benchmarks below.

The process inspector reads logs off the render thread. It reuses unchanged
sessions by file length and modification stamp. Only a sample, filter, sort or
disclosure invalidates the flattened tree. The row renderer visits the visible
range. The inline tree is separate: it follows the most recent parent born
before each child. Neither tree trusts a persisted PID as live ownership or
reconstructs arguments from saved child telemetry. See
[`cell_processes_tests.blood`](../../blood/cell_processes_tests.blood) and
`replay_joins_reversed_samples_by_output_file_without_process_arguments` in
[`terminal.rs`](../../tests/protocol/terminal.rs).

## Rust reference renderer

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
