# Freehands in Blood — development preview

The native host is **not** the release binary. It opens existing profiles read-only;
`//:freehands` and the distribution targets remain the reference implementation.
Run these from the repository root:

```sh
bazel test //blood:test //blood:workers_test
bazel run //blood:freehands -- sessions list --all
bazel run //blood:freehands -- sessions export ID --html
bazel run //blood:freehands -- sessions check ID   # inspect SELF recovery, no writes
bazel run //blood:freehands -- code_mode list      # manifest-only
bazel run //blood:freehands -- code_mode check ID  # launches a trusted worker
bazel run //blood:freehands -- --all        # terminal browser
bazel run //blood:freehands -- --gui --all  # desktop browser
```

Use `--home DIR` for a separate profile. The desktop preview requires native graphical
support; the automated rendering tests encode a headless scene, not a live window.
Enter opens the selected journal at its newest entry. Use ↑/↓ or Home/End to
change entries, Page Up/Down to read longer entries, Enter to reload, and Esc
to return. Only the current section and a byte index of valid rows are kept;
referenced patches are loaded on selection.

## Build and architecture

`MODULE.bazel` pins a release seed and a source archive of the fork. The seed
builds `driver/` and the fork compiler. The latter builds Freehands from a
private, staged copy of the Blood packages and the sources here. `host.blood`
is the root package, `workspace.blood` chooses members, and `package.blood` is
the application. No sibling checkout or installed Blood is used. `//blood:test`
participates in `bazel test //...` and runs the Blood tests, the fork's GPU
bridge tests, and the built executable with a disposable home.

`browser.blood` uses one `tui.View` for the console and desktop. The latter
encodes the cell grid through `tui.gpu` rather than spawning a terminal.
`workspace_sessions.blood` uses the fork’s pure Blood Git reader to validate
registered sibling checkouts and attach branch labels. `session.blood` projects `session.json` without persisting that partial model.
`export.blood` renders `journal.jsonl` plus referenced diffs, never model-private
transcript items. Directory names and IDs must match. Missing or malformed
IDs are not used as arbitrary paths.

`history.blood` inspects SELF checkpoints and pending v1/v2 batches, preserving
both edited and rollback prefixes. Repairs are in memory only. `provider.blood`
loads registrations beside the executable or under the profile. `wire.blood`
checks prompt, initialization and draft diagnostics using separate short-lived
workers. `code_mode check` executes installed programs as the current user;
only check trusted providers. Pending mise registrations are listed, never
installed or executed by discovery.

### Run a direct notebook

`//blood:freehands` alone has no bundled workers. To try the same payload used
by `//blood:workers_test` on a Unix host:

```sh
bazel build //tools/distribution:blood_preview
preview=$(mktemp -d)
tar -xf bazel-bin/tools/distribution/blood_preview.tar -C "$preview"
printf '%s\n' '[{"action":"eval","code":"const x = 21"},{"action":"eval","code":"x * 2"}]' |
  "$preview/freehands-blood.exe" --home "$preview/profile" notebook javascript
```

`notebook NAME` reads a JSON array of up to 512 cells (8 MiB) before running any.
It emits one JSON line with `completed` metadata and `output` per finished cell.
`eval` shares a live interpreter when supported, `inspect` uses a fresh process,
and `stack` and `pop` require the corresponding capabilities. One batch owns a
new temporary working directory and session. **This is not a sandbox**: only
run trusted code and workers. Files outside the directory can be modified. The
preview does not admit managed jobs, enforce editing declarations, or save
notebook state. It aborts the worker group on exit or protocol failure rather
than retrying a possibly side-effecting cell.

The native archive smoke test checks the pending catalog and probes each bundled
worker before actually evaluating cells. It checks JavaScript stack depth,
inspection isolation, and DuckDB null cells, not just exit codes.

## Migration gates

The Rust suites remain enabled. The starting tree at `ed6413c` contains 771
Rust `#[test]` / `#[tokio::test]` declarations (not a coverage percentage).
Do not switch the release binary or discard the reference tests based on a
successful build of this preview. Check behavioral compatibility in particular:

* Session locks, staged live/last-good documents and pending suffixes, SELF edit
  rollback, clean API boundaries, compaction, usage and pricing.
* Model streams, prompt assembly, cancellation, ACP and code-mode v1 workers;
  provider selection, explicit mise installation and supervised jobs.
* The protocol 2 admission policy and path comparison are tested in Blood.
  Still needed: live roster and IPC integration, dead-owner recovery and writer
  fencing. Never allow uncoordinated preview writes to a shared workspace.
* Per-worktree Git object stores, ignore semantics, peer evidence, guarded
  restore, finish/merge, and recovery. Display patches are **not** undo data.
* Interactive editing, streaming timeline, rendering and OS integrations on
  Linux, macOS and Windows; actual packages, install and provider checks.

### Disposable notebook snapshots

`notebook NAME --changes` adds a `changes` array to each completed cell, with
`path`, Git-style `status`, a display `patch` and a `declared` flag.
Cells may include `"editing":["relative/path"]`. Declarations are checked
before starting the batch and before each cell. They describe intended writes,
not permissions: an undeclared change is still reported. This opt-in works inside the
new temporary `work/` only. Worker state lives under `session/`, and Git objects
in `objects/`. All three are removed on normal exit. The host creates a baseline
and a commit after each cell, including unsuccessful cells; it does not retry a
cell if capture fails. This is a comparison of successive states, **not** proof
of which process wrote a file. No project checkout or live undo history is used.

The capture honors nested `.gitignore` rules and the default snapshot excludes.
It skips new files over 1 MiB for the batch; files already captured stay tracked
through ignore changes. The preview refuses scans beyond 64 levels, 100,000
entries or 64 MiB of regular file data per scan. Patches over the display budget
are marked omitted; they are not restore inputs. Nested Git repositories are
not represented as submodule commits. Shared-workspace capture, durable undo
and restore still require peer ownership and recovery checks.
