# Conversation rendering performance

## Recorded comparison

[Download the paired terminal atlas](../../docs/images/blood/terminal-comparison.zip)
from the repository (use **Download raw file**), unzip it and open
`index.html` locally. No server or account is required. Select a state, toggle
**Stack** for smaller screens, or **Highlight** to inspect differences.
`frames.csv` has the underlying counts. The archive contains no raw PTY logs.

Linux, Midnight, disposable profiles, host revision `9539ed2`. The same
94 scenarios ran on each host at each geometry. This is a sample of reachable
states, not every possible state or a pixel-equivalence test.

| Columns × rows | Identical characters | Identical characters and visible styles | Median cells with visible style differences |
| --- | ---: | ---: | ---: |
| 80×24 | 63 / 94 | 19 / 94 | 12.5 |
| 100×30 | 65 / 94 | 20 / 94 | 9.5 |
| 140×42 | 63 / 94 | 15 / 94 | 12 |

No values were masked. All three sizes matched text for chat, the slash tray,
Settings, worktree actions, peer activity and the open process tree. Differences
include the extra Phosphor Red entry, a long provider label separator,
compact path truncation, draft checking, elapsed times and frame rates. Text
matches can still have different cursors, borders and source colors. Some
visible glyphs (including emoji) also depend on the renderer and system fonts.

Desktop captures, same Midnight profile and 1344×756 window, on software Vulkan:

| Rust | Blood |
| --- | --- |
| ![Rust chooser](../../docs/images/blood/rust-chooser.png) | ![Blood chooser](../../docs/images/blood/chooser.png) |
| ![Rust chat](../../docs/images/blood/rust-chat.png) | ![Blood chat](../../docs/images/blood/midnight.png) |

## Keyboard interaction audit

[Download the separate keyboard atlas](../../docs/images/blood/keyboard-comparison.zip)
(**Download raw file**, extract, open `index.html`). It covers 20 editing
sequences × three sizes. The terminal captures include the live FPS badge:
11/60 pairs match every character as recorded; 48/60 match text if only that
badge is ignored. None match every visible style cell. The CSV is unadjusted.

The four differing sequences at each size are `draft_cut` (isolated Rust
cannot reach a desktop clipboard; Blood writes OSC 52 to the PTY),
`draft_lines` and `draft_shift` (Blood keeps combining marks with the base
character), and `sheet_undo` (the asynchronous Checking… notice). Do not
infer clipboard contents or submission behavior from the captures. The shared
`terminal::composer_*` tests verify actual request bodies. The worksheet tests
check click placement, recall, paging and complete sorted CSV output.

To repeat just this subset, use the command below with `--states` set to:

```text
draft_select,draft_replace,draft_paste,draft_cut,draft_cancel,draft_word,draft_shift,draft_undo,draft_redo,draft_yank,draft_ends,draft_lines,draft_wrap,draft_slash,draft_help,draft_search,settings_undo,resume_replace,sheet_undo,cell_undo
```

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

The [worksheet tests](../../blood/worksheet_tests.blood) also exercise folded
cells, relative SQL hit boxes, separate environment scroll offsets, and a
1,000-binding filter across 160 warm redraws. The dock retains the sorted rows
on the interpreter and only copies visible labels. Worksheet and JSON views
retain token runs across reflow; the lexer stops at the Rust limits of 16 KiB
per physical line and 128 KiB of preceding source, leaving later text readable.
The [pinned TUI renderer](https://github.com/zachgrayio/blood/blob/df558167c964c2394d530b4fddb61adf48802b4f/pkg/tui/view.blood#L785)
can reuse styled single-row rasters, bounded at 32K cells. Its regression test
checks scroll, text, style, width and pool invalidation. These are guardrails
against repeat work, not a measured Rust/Blood frame-time comparison.

## Paired input latency

[Raw Linux samples](../../evals/results/viewport-linux-6f37078.csv), commit
`6f37078`. Use the virtual environment from the capture instructions above.
The benchmark never submits a prompt. It drives real PTYs, **not** the GPU
window or a terminal emulator's display loop.

```sh
bazel build -c opt //src/bin:freehands //:freehands
/tmp/fh-vt/bin/python tools/viewport-probe/latency.py \
  bazel-bin/src/bin/freehands bazel-bin/src/bin/freehands-blood.exe > /tmp/fh-keys.csv
```

Each host resumes the same synthetic conversation with 1, 100 or 1,000 copies
of a user question and Markdown answer. The terminal is 120×40, Midnight,
with the Starlark and SQL dock. After readiness and eight warm-up keystrokes,
we time 160 unique double-width characters, one at a time. The clock starts
before writing the key and stops when the corresponding UTF-8 glyph arrives
on the PTY. Echo is off. We verify the character in the decoded lower screen
outside the timed interval. Four rounds alternate host order (640 samples per
host and length). Median and nearest-rank p95 in microseconds:

| Saved turns | Rust median | Rust p95 | Blood median | Blood p95 |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 502 | 807 | 289 | 608 |
| 100 | 539 | 773 | 270 | 528 |
| 1,000 | 510 | 808 | 286 | 567 |

This checks for history-dependent work in **warm typing**, not first layout,
scrolling, startup or presentation time. Per-process variation is substantial:
at 1,000 turns Rust round medians spanned 186–695 µs and Blood 268–299 µs.
The samples within each process are correlated. Don't treat the pooled ratio
as a general speedup or impose a timing threshold in CI.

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
