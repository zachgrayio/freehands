# Filesystem activity (experimental)

Use this to see paths outside the checkout, even with Git snapshots off. It is **not a sandbox or a complete audit trail**. The monitor needs no administrator permissions, additional services or tracing tools. It runs during local model tool use in chat and `exec`, not across the entire machine.

```sh
# Linux or macOS
FREEHANDS_FS_ACTIVITY=1 FREEHANDS_WATCH_DIRS="$HOME/config:$HOME/other/src" freehands
```

```powershell
# Windows PowerShell
$env:FREEHANDS_FS_ACTIVITY = '1'
$env:FREEHANDS_WATCH_DIRS = 'C:\work\config;C:\work\other\src'
freehands
```

`FREEHANDS_WATCH_DIRS` is optional. Use absolute directories, not globs. Unset `FREEHANDS_FS_ACTIVITY` or set it to `0` before starting Freehands to turn this off. It is off by default.

This switch controls outside-workspace monitoring and journal recording, not [local ignored-file previews](peering.md#checkpoints-undo-and-lifecycle). Notebook workers also return a bounded, ephemeral path and content fingerprint report for live previews when auditing is off. Fingerprints are never journaled and are not proof of authorship.

## Search this session

Enter **`/audit`** in chat or select the desktop **Audit** tab, including during a turn or after resuming the session. The inspector reads the local event journal, not the destinations. Opening it never turns monitoring on or reconstructs earlier unrecorded writes.

The list is newest first. **Write** means a notebook helper reported success; **Seen** means a filesystem notification from an unknown writer. The same path can appear in both. Select a row for its full path, timestamp and provider or observed operation. A “gaps reported” header means at least one coverage or activity record flagged missing data.

Type or paste to filter by path, provider, source or operation, ignoring case. Use **↑/↓** or click to select, **PgUp/PgDn** to read, **F5** to reload with the same filter, and **Esc** to clear the search or return to chat. The inspector only includes records outside the working directory; use `/edits` for workspace changes.

## Reading the results

Chat shows a short notice with up to three paths. The local session's `events.jsonl` has two kinds of records:

- `filesystem_coverage`: current watch directories. Read the latest list for this turn. Roots can be added before a command runs.
- `filesystem_activity`:
  - `source: helper` — a worker reported its `write` helper succeeded. `provider` and `output_file` associate it with a tool call. `paths` lists the resolved destinations, including workspace paths. Only outside paths are highlighted in chat. Reports come from the worker, not a trusted system audit.
  - `source: observed` — `paths` maps each nearby path to the last event type in this batch. A rename may appear as deletion and creation. **Any process** could have made the change, including you, a build or another agent. A helper write can appear in both sources.

For example, from the session directory:

```sh
jq 'select(.kind == "filesystem_coverage" or .kind == "filesystem_activity")' events.jsonl
```

**Privacy:** These records persist with the session. Filenames can reveal private information about unrelated work; review logs before sharing. Monitoring adds no file contents, model input, peer claims, or Undo actions. Existing tool output, prompts and transcripts have their own logging behavior.

## Coverage and limits

- JavaScript, Starlark, OCaml, C++, Blood and optional Python support helper reports in updated workers. They work outside watched directories. Direct language I/O, Bash, SQL, external programs and background jobs have only observer coverage unless an actual instrumented helper is used. A failed or interrupted cell may have altered files without a completion report.
- Native directory notifications use inotify on Linux, FSEvents on macOS and ReadDirectoryChanges APIs on Windows. The monitor starts at the first tool wave, stays active between calls in the turn, and closes at turn end. It does not poll the home directory or take extra Git snapshots.
- Only direct children of the workspace parent and grandparent, home, existing `~/.config` and additional directories are reported. Filesystem roots and directories inside the workspace are skipped. Regular workspace snapshots still work separately. In solo mode an accepted `../` or `../../` file declaration can also register its existing containing directory for the rest of the turn. This does not change validation or peer restrictions. Directly watching a parent does **not** cover a whole sibling repository.
- At most 16 watch directories and 32 helper reports per cell. Observations drain asynchronously in batches of up to 128 distinct paths, including during long commands. A burst can span many batches; the three-name chat sample is independent of journal retention. Partial batches flush at tool boundaries or after about 250 ms. If the writer falls behind, the bounded queue (32 waiting full batches) drops excess batches and flags a gap instead of stalling the watcher. Paths are limited to 4,096 UTF-8 bytes. `incomplete: true` indicates a known issue such as a failed registration, overflow or truncation. **False does not guarantee completeness.** Events may be delayed past teardown, merged or silently dropped by the OS, particularly on network filesystems. The reported path reflects resolution around the write, not a stable file identity.

## Measure locally

```sh
bazel test //tests:protocol --test_arg=--ignored --test_arg=audit_burst --test_arg=--nocapture --test_output=all
```

Use `//tests:protocol_windows` on Windows. Include `[bench-audit]` in a PR build's commit message to run on all three native Buildkite workers. `AUDIT_BENCH` lines report six alternating off/on pairs with a local mock model and snapshots off: first tool round trip, median of nine warm helper calls, time to create 1,000 files in the watched parent from a separate writer (excluding delivery wait), unique burst filenames received, and known gaps. This measures observer overhead, not authorship. Timings depend on the build profile, host load and filesystem. Do not compare absolute times between workers.
