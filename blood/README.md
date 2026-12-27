# Freehands in Blood

On this branch, `//:freehands` and the `rules_pkg` release archive use the Blood
host. The Rust executable (`//src/bin:freehands`) remains a test and benchmark
reference. Use a disposable workspace and profile when comparing the two.
Run these from the repository root:

```sh
bazel test //blood:test
bazel test //tests:blood_acp //tests:blood_state //tests:blood_mcp //tests:blood_protocol //tests:blood_peer_stress
bazel run //blood:freehands -- worktree list  # status, active and recent sessions
bazel run //blood:freehands -- sessions list --all
bazel run //blood:freehands -- sessions export ID --html
bazel run //blood:freehands -- code_mode list      # manifest-only
bazel run //blood:freehands -- code_mode check ID  # launches a trusted worker
bazel run //blood:freehands -- --all        # terminal browser
bazel run //blood:freehands -- --gui --all  # desktop browser
```

Use `--home DIR` for a separate profile. Phosphor Red (`phosphor-red`) is the
Blood default in chat and both browsers. Existing `theme` values in `config.json`
win; use `/theme` in chat to choose a palette or `/theme phosphor` for green.
The reference application's default remains Midnight. Monochrome and ANSI-16
terminals retain their native colors and reverse-video selection.

On Linux, install the development packages for XCB, Wayland, xkbcommon,
Fontconfig and FreeType, plus the HarfBuzz runtime and a Vulkan driver.
Bazel supplies the WebGPU SDK, the static renderer and HarfBuzz headers.
`//blood:test` checks the linked desktop symbols as well as the shared cell
grid; CI does not need to open a graphics device.

In the `--all` browser, Enter opens the selected journal at its newest entry. Use ↑/↓ or Home/End to
change entries, Page Up/Down to read longer entries, Enter to reload, and Esc
to return. Only the current section and a byte index of valid rows are kept;
referenced patches are loaded on selection.

### Manage closed sessions

`sessions export ID -o FILE` writes Markdown, or HTML with `--html` or an
`.htm`/`.html` extension. `sessions rename ID TITLE` updates only the title.
`sessions rm ID` permanently deletes one session after a `y` confirmation;
`--yes` skips the prompt. As in the reference CLI, unique prefixes resolve
across all directories. Both mutations acquire `session.lock` and recheck the
selected folder before writing. Removal detaches the directory under lock
before deleting it; it leaves shared workspace snapshots alone.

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

### Test the native bundle

`//blood:freehands` and the reference host use the same Bazel development
payload: seven workers, manifests, optional mise definitions and Clang SDK.
`//blood:host` is the standalone compiler output. To check the actual
`rules_pkg` archive used by `//blood:test` on a Unix host:

```sh
bazel build //tools/distribution:archive
preview=$(mktemp -d)
tar -xf "$(bazel cquery --output=files //tools/distribution:archive)" -C "$preview"
"$preview/freehands" --home "$preview/profile" code_mode check javascript
```

The test probes all seven workers, exercises live and isolated interpreters,
checks SQL nulls, bindings, stack depths and file changes, then drives the
shipped `exec --json --sync` against an offline WebSocket fixture. The host
writes the same SELF documents used by interactive sessions. No test-only
command or alternate request format is required.

`guidance.blood` builds the exec, TUI and ACP workspace context from the saved
trust decision for the physical project root. Personal guidance is always
considered. Only trusted projects contribute nested AGENTS.md and CLAUDE.md
files and local skills or commands. Manual skills remain in the command
index without advertising their bodies. Use the slash menu for manual commands.

### Interactive chat and notebooks

With the extracted archive, a trusted Responses server, and a test API key
in `OPENAI_API_KEY` for this loopback example:

```sh
"$preview/freehands" --home "$preview/profile" --auth api --base-url http://127.0.0.1:8080/v1 --tool bash tui
"$preview/freehands" --home "$preview/profile" --auth api --base-url http://127.0.0.1:8080/v1 --gui
```

With no subcommand, Freehands opens terminal chat. Use `--gui` for the
workspace chooser, or `--gui -c` to continue here. The chooser needs neither
an API key nor an installed worker. Click a folder to collapse or expand it,
**+** to start a session, or a conversation to open it. F8 focuses the sidebar (type to filter by folder or
title, ↑/↓ and Enter to select); F9 refreshes the list. Drag the divider to
resize the sidebar. Use the toolbar toggle to collapse or reopen it.
Live sessions show a dot, colored by whether a turn is running. Ctrl+N
creates a session in the active folder. Ctrl+W or `/quit`
closes just the current session. Ctrl+Q or closing the window stops all
sessions, including turns running in the background.

Right-click a session or press F10 in the sidebar to rename, fork, start or
end it, or move it to session trash. An external owner prevents renaming and
deletion. Right-click a folder to start a new session or create a worktree.
Folder cleanup previews the affected histories before asking for confirmation.
Removing an empty managed checkout keeps its branch and commits. F7 shows
or hides leftover folders that no longer have a registered worktree.

The native desktop frame draws the sidebar, Chat / Peers / Context / Edits /
Trace tabs, palette menu, settings gear and Subprocesses button in Blood’s
`ui` scene. Only the session content uses the shared terminal grid. Switching
views keeps your unsent question and worksheet drafts. Theme changes apply
to all sessions in this window. Type `/` to open suggestions **below** the input;
`/code` opens a worksheet. The worksheet history and Environment binding
list respond to the wheel independently.

[Compare with Rust](../tools/viewport-probe/README.md#recorded-comparison) ·
[Command tray](../docs/images/blood/slash.png) · [Settings](../docs/images/blood/settings.png) ·
[Desktop theme menu](../docs/images/blood/appearance.png)

Both interfaces use the same dispatcher, session, worksheets,
rendered grid and keyboard handlers; the window does not run a PTY. Use
Ctrl (Command on macOS) with `+`, `-`, or `0` to zoom or reset; use the same
modifier with `V` to paste. Drag to copy visible text, or use `/copy`. Worker messages
wake the event loop even when there is no input. Each open session retains
its own draft and live interpreters; only the selected session receives input.

[Desktop conversation](../docs/images/blood/window.png) ·
[Live worksheet](../docs/images/blood/window-worksheet.png)

In a trusted workspace, click local links to preview Markdown, highlighted
source, PNG, JPEG, WebP or SVG. Scroll or follow document-relative links;
Esc returns to your draft. For images, use `1` for actual size, `0` for fit,
`+`/`-` to zoom and the arrow keys or wheel to pan. Markdown image captions
are searchable. Only visible local previews are decoded, on a background
reader; Markdown never downloads remote images. Closed SVG fences can also
render inline. The desktop uses GPU textures. With measured cell dimensions,
the console can upload Kitty, iTerm2 or Sixel images; other terminals use
half blocks. Set `FREEHANDS_IMAGES=blocks` for text-only rendering, or
`FREEHANDS_IMAGES=probe` to allow graphics negotiation over SSH.
Set `FREEHANDS_IMAGES=off` to disable console image previews (also disabled
under tmux and screen). Text previews still work with images off.

The folder trust prompt controls project guidance, **not** sandboxing. Tools
can run arbitrary code in the selected workspace. Do not share it with other
agents. Use Enter to submit, Ctrl+C to interrupt, `/code NAME` to switch workers
while idle and `/quit` to exit. Enter during a turn queues a follow-up;
Alt+↑ recalls the newest queued prompt into an empty draft. Interrupting a
turn restores queued prompts ahead of the draft. Reopen with `--resume PREFIX` or `-c` in the same
folder in place of `tui`. Use `--resume` or `/resume` without an ID to browse
sessions. Ctrl+A toggles all folders; Ctrl+R renames and Ctrl+D moves a closed
session to trash after confirmation. Switching folders checks trust again.

`fork [PREFIX]` starts an independent session in the same workspace. With no
prefix it opens the picker. During chat use `/fork` while idle. Forking a busy
session uses its pinned pre-turn history, output inventory and journal position.
Copied patches are for display only. Billing counters start at zero; files in
the workspace are **not** copied or isolated.

### Shared checkouts and undo

TUI and ACP sessions can share a roster with the Rust host. Use F2 or
`/peers` in chat or `peer list` from the same workspace and profile. If the
roster is unavailable, do not edit concurrently in the uncoordinated session.
A reservation serializes declared edits; it does not sandbox the command.

`/worktree` opens the checkout picker. Moving a conversation transfers its
private checkpoint objects, not just the current patch. The source is only
cleaned after publication; review any skipped paths in the report. Use
`/worktree finish` to merge and return, not to discard uncommitted work.

`/undo` previews the most recent turn while idle. Select Yes with ↓ and Enter.
Overlapping later writes require a second confirmation, initially No. The
next `/undo` can put those overwritten files back while this workspace stays
open. The host rechecks versions and peer evidence on confirmation. Never
rely on undo for ignored files, unverified edits or unsaved editor buffers.

## Compatibility checks

Run `bazel test //... --nocache_test_results --flaky_test_attempts=1`. The
Rust suites run in full. [tests/BUILD.bazel](../tests/BUILD.bazel) shows which
cases also exercise Blood directly. An original test constructing a Rust
`Agent` would still be testing Rust if we only changed the CLI executable.

| Contract | What runs against Blood |
|---|---|
| ACP and MCP | All cases in both suites. Includes real stdio, HTTP streams, callback isolation, model requests, cancellation and reconnect. |
| Peer stress | [Same controller, barriers and assertions](../tests/peer_stress/README.md); a separate Blood test entry point owns each participant. CI also runs the ignored capacity rollover on Linux and macOS. |
| State | The CLI cases run on both hosts. The remaining application cases are ported to [state](state_tests.blood), [workspace](workspace_tests.blood), [guidance](guidance_tests.blood) and [auth](auth_tests.blood). Runfiles escaping tests the harness, not the app. |
| Protocol: terminal and workers | All terminal cases plus the CLI, interpreter and lifecycle cases listed in the BUILD file. [Archive tests](archive_tests.blood) exercise the shipped workers. [Monitor tests](monitor_tests.blood) drive the original job fixtures. |
| Protocol: Rust `Agent` internals | [Shared ACP fixtures](../tests/acp) drive compaction, stored memory, Responses, notebook lifecycle and transcript edits. The shared terminal tests and [native steering tests](steering_tests.blood) cover live steering and successor validation. |

The translated tests are not a one-to-one assertion or code coverage count.
Some original cases exercise only the Rust worker SDK, launcher or PTY harness.
CI checks the desktop link and grid, not physical GPU performance. Model and
login tests use local fixtures, not live accounts. Use isolated workspaces for
manual checks, particularly undo and peering. The [paired benchmark](../evals/host-benchmarks.md)
uses the reference and Blood binaries with identical worker files.

### Registry commands

`code_mode add [NAME] DIRECTORY`, `code_mode install NAME`, and `code_mode remove
NAME` use the same `code_modes/NAME.toml` registrations as the reference CLI.
Direct add does not launch the worker. For locked providers, `--yes` (or `--mise`
on add) approves running mise and the worker **as your user**. A separate host
checks the staged registration before publication. Removal leaves the provider
source and its tools untouched. See [optional providers](../docs/optional-code-modes-mise.md).

`mcp list`, `mcp add NAME --url URL`, `mcp add NAME -- COMMAND [ARGS]...` and
`mcp remove NAME` share the reference `config.json` and `config.lock`. Registry
edits do not start servers. `mcp tools SERVER [TOOL]` and `mcp call SERVER
TOOL [JSON]` support stdio and Streamable HTTP POSTs (HTTPS or loopback
HTTP). Responses may be JSON or server-sent events. The client returns on
the matching result, not stream closure, and never follows redirects or
replays a broken invocation. Legacy standalone SSE endpoints are not supported.
User config expands `${NAME}` at connection time. Binary results go to
session outputs (or the temporary directory).

### Noninteractive compatibility

Use the extracted host with a **trusted** local Responses WebSocket server:

```sh
OPENAI_API_KEY=local-test-only OPENAI_BASE_URL=http://127.0.0.1:8080/v1 "$preview/freehands" \
  --auth api --memory self --tool javascript --self-continuation=true exec 'Task'
```

`exec` permits **unsandboxed execution in
the current directory** and writes a new locked session. Use a disposable
checkout and separate `FREEHANDS_HOME`. As in Rust, `exec` and `acp` send
`OPENAI_API_KEY` as a bearer token and `session_id` during each WebSocket
upgrade. **Set a dedicated local test key; never use a real key with a mock.**
`--base-url` overrides `OPENAI_BASE_URL`. The default HTTPS endpoint is
`https://api.openai.com/v1`. The host upgrades HTTPS to a Responses WebSocket
after authenticating the server using the platform trust policy and original
host name. HTTP is restricted to loopback unless `exec --allow-private-http`
is used with `--auth api` and a literal private IPv4 address. Only use a
scoped proxy token in this mode.
There is no insecure retry, certificate bypass, or redirect. `doctor` checks
model discovery. `--auth auto` prefers a saved ChatGPT login only for SELF
at the default endpoint; `--auth chatgpt` requires that route. Refresh uses
the same `auth.lock` and `auth.json` as Rust. `login` prints the authorization
URL and tries to open it in a browser; the callback listens on 127.0.0.1:1455.
`login --logout` removes local credentials before attempting issuer revocation.
Keep test profiles separate. Solo `exec` does not take workspace checkpoints.

For ChatGPT, `--chatgpt-websocket=false` (or `FREEHANDS_CHATGPT_WEBSOCKET=false`)
selects HTTP/2 with streamed responses. API-key requests still use WebSockets.
A refused ChatGPT WebSocket upgrade can also select HTTP/2 before the first
submission. Certificate failures, requests for backoff, or errors after a
submission never cause that switch. HTTP/2 sends full SELF history without
socket-local continuation IDs, and follow-up messages queue instead of steering.
Concurrent editor sessions share a connection but have separate stream IDs,
response limits and cancellation. Both transports use the platform verifier.

At startup, `.env` and `.env.local` in the Freehands home and then a previously
trusted working directory can set `OPENAI_API_KEY`, `OPENAI_MODEL`,
`OPENAI_REASONING_EFFORT` and `OPENAI_CONTEXT_WINDOW`. Values are literal;
use environment variables or CLI flags to override them. Files cannot redirect
requests or populate the environment passed to a worker.

Bazel links the pinned upstream rustls-ffi static archive from the Blood
`rustls` package. This new binding has not been independently audited. The
native Blood TLS engine serves as a test peer, not a production verifier.
`//blood:test` checks TLS records and a local WSS exchange with a test CA,
including rejection before upgrade. No build or test needs an API key.

`exec --json --sync` prints a ready record, reads one JSON string line and
holds the session lock until stdin closes, even on a failed turn. Use
`--compaction-threshold N` to enable SELF compaction for that session.
Use `exec --peer` to join workspace coordination and take snapshots. The host
uses the original prompt templates and model catalog compiled into the binary.
The original Auto routing and external Python worker fixtures exercise the
CLI, WebSocket requests, continuation, provider-specific state and reset.

`freehands rg` dispatches to the pinned Blood `bgrep` before profile or agent
startup. As with the reference host, `--no-require-git` precedes user flags.
This is a different engine; the version banner identifies it and the ripgrep
CLI compatibility target separately. The original tests cover configuration,
exported trees and empty-PATH worker calls, including a PCRE pipeline.

`exec` handles worker-protocol spawn, poll, await and cancel, with an eight-job
limit per live provider.
On Unix each job has a `--internal-job` supervisor with the same stdin lease,
startup and completion frames, timeout grace and child accounting as the
reference. Linux also adopts detached descendants. Windows uses the runtime's
Job Object. Completed jobs append `notebook_job` events to `events.jsonl`.
Click **Processes** in an expanded command to see the sampled tree. The last
sample stays with the cell, even for parallel inspections that finish out of
order. A resumed session shows executable names without argument lists.
The saved command itself is still part of the journal.
Foreground workers use separate leases and helper checks. Linux uses a
subreaper, Darwin uses the supervisor control socket and kqueue, and Windows
uses pinned Job Object members. Background job history includes sampled CPU,
RAM and up to 128 members keyed by PID and creation time. The in-process
reader watches the latest sample without blocking the supervisor. Measured
job tests use the original process-tree fixture, including its Linux setsid
case. The subscribed foreground runner merges worker launch hints with OS
samples for display only. Its held-job fixture runs the bundled V8 worker;
the console exposes the samples in `/processes`. Linux also samples bounded argv, but Windows
uses worker hints only. Resource member rows never include argv.

Independent `inspect` calls in `exec` run as bounded waves, with the same
`--parallel-reads`, `FREEHANDS_PARALLEL_READS` and `parallel_reads` setting as
the Rust host. Each inspection owns a fresh interpreter. A live cell or an
invalid invocation ends the wave; completion order never changes the journal
or model output order. Both hosts run the same OCaml barrier fixture.

### Editor compatibility

`--auth api --memory self --tool bash acp` serves ACP v1 over stdio with
`OPENAI_BASE_URL=http://127.0.0.1:PORT/v1` or an HTTPS base URL. As in `exec`, only use a trusted
server and disposable workspaces: **model tools run unsandboxed**. This is
a local stdio service. ACP tests use the complete shared suite,
including peered sessions and negotiated live editor notices.

Each lane retains its own persistent notebook workers across prompts. Jobs
and turn-scoped shells still stop when the turn ends. Reopening a session
starts fresh workers and reports lost bindings. SELF refreshes the generated
environment and MCP hints in the saved and rollback contexts without replacing
saved guidance. Stored mode sends corrections as deltas and retains pending
reset notices until a clean answer.

Editor `mcpServers` are literal, separate from user configuration and bound
until the editor closes that lane. Each execute frame gets a fresh loopback
endpoint. Idle clients are reused within that session only; cancelling an
in-flight call discards its connection. Only the names are reserved on disk
so a disconnected editor server cannot silently route to a global one.
Treat editor commands as trusted executables, just like configured workers.

The shared `tests/acp` harness covers parallel sessions and cancellation,
content blocks, tool progress, model budgets and costs, connection loss,
lock handoff and session management. `session/load` replays public history;
`session/resume` does not. Both require the full session UUID and original
working directory. ACP reopens SELF histories, including interrupted tool
batches and edits awaiting provider validation. API-mode sessions resume by clean server ID.

With `--memory api`, both ACP and `exec` use stored Responses. The server receives
instructions on every call and only the new input since the previous response.
No SELF transcript, mirror or pending batch is written. The public journal,
tool output and usage log are still local. Only a completed answer advances
`clean`, `clean_context` and `clean_tool`. Cancellation drops the unfinished chain,
not the usage already charged. Compaction is performed by the server, using the
same model catalog, reserve and threshold settings as the reference host.

SELF continuation is single-use and local to a live socket. Tool results and
follow-up prompts can use a delta if the request settings and transcript prefix
still match. A definitive first-frame cache miss retries the full local input,
not the tools. Quota failures and ambiguous disconnects are not replayed.
Only SELF can replay after a service restart (1012/1013) during generation;
explicit pre-generation transient rejections have a separate retry budget.

SELF uses measured input only when the saved transcript prefix and request
schema still match. On a threshold or clean first-frame overflow the host can
summarize older complete groups without tools or visible assistant output.
Successful compaction archives the original bytes in `outputs/compaction-*.json`
and keeps the prior recovery history until the next accepted response. Summary
requests contribute to billing, not to the active context meter or step limit.

Both ACP and `exec` check SELF edits after tools. User and developer appends
follow the entire pending exchange. Invalid call/output pairs produce the
reference warning. Until the model accepts an edit, `last_good.json` retains
the previous input with the completed work. A plain initial HTTP 400/422
rejection retries that history once on a new connection, not the tools.

Use a separate `FREEHANDS_HOME` for testing. In contrast to `sessions rm`,
ACP deletion moves the closed session to `trash/` without purging it.

ACP edits use the reference private Git store and `snapshots.json` format.
The host records before/after trees, verifies declared paths against object
and mode transitions, and checks overlapping live and departed checkpoints.
A missing boundary or open peer cannot grant exclusive restore rights.
`session/load` reads original blobs, never the current file. Explicit ignored
writes are metadata only. The shared ACP tests include applying a saved
command action with the Rust restore engine. The console supports guarded
whole-turn undo and put-back. Click **Undo** on a command or turn file to
reverse that edit only. **Undo ours** is available for mixed text when the
verified intervals can be separated. Neither action can force an overwrite.
Revised patches are replayed from the journal after restart. A mixed Git
operation can retain incoming files while reverting separately verified
local changes.
Use a separate profile and workspace, not concurrent agents on a real project.

## Interactive worksheets

In chat, click a cell to expand its source and output. `/notebook` switches
between individual cells and grouped tasks without resetting the interpreter
or changing the tools sent to the model. The **Environment** dock shows live
bindings by provider. Click a provider to fold it or type in the filter to
narrow the list. Select a row in **Cells** to open the corresponding source.
Drag the divider to resize the dock, or click it to collapse it.

Click **Ask ▾** or press Alt+↓ to choose a provider without sending your
question. This editor and the worksheet have separate drafts but share live
bindings. Enter or **Run cell** waits for the current syntax check when the
provider supports it. Editing, a click, switching focus or leaving the field
cancels a pending run. Ctrl+Enter skips the syntax check. Shift+Enter and
Alt+Enter insert newlines. Esc interrupts a running cell or returns to Ask.

From `tui`, use `/code` or `/code view starlark` (a provider in the current
route). Enter inserts a line; Tab completes a binding or keyword. Ctrl+Enter
or **Run cell** submits directly to the same interpreter as the model. This is
real code execution, not a sandbox. The next model turn receives the reference
harness notice about possible changes, not a made-up model call. F6 toggles
history, Page Up/Down reads previous cells, and Esc returns to chat. During a
model turn the sheet is read-only; Ctrl+C interrupts the turn.
In Auto, switch providers with Alt+1–9, Ctrl+Page Up/Down or the tab bar.
Drafts stay with each provider. Failed cells keep the original draft; Pop
requires confirmation and restores bindings only, not files or subprocesses.
Reopening a session shows the last saved command and output per provider,
without replaying the commands or recreating any bindings.

Click a SQL column header to sort ascending, descending, then return to the
original order. Inline chat only pages through the wire preview. In the live
worksheet, use ◀ ▶ ▲ ▼ to page through the private result cache and **CSV**
to save the sorted rows under Downloads (or the user home directory). **CSV
preview** means the result exceeded the worker’s row, column or byte budget.
The cache isn't part of the transcript or a fork. It is removed on worksheet
eviction and session close.

[Chat](../docs/images/blood/chat.png) · [Starlark](../docs/images/blood/worksheet.png) ·
[DuckDB](../docs/images/blood/sql.png) · [Desktop journal](../docs/images/blood/desktop.png).
These Linux captures use a scripted local Responses exchange and real workers.

`/context` shows the registered prompt and the saved SELF input, not the
public journal. Use ↑/↓, Home/End and Page Up/Down. Delete then `y` removes
an item and its paired tool record if any. Esc cancels. The original remains
available for server rejection rollback. During turns and in API memory the
inspector is read-only. `/processes` and `/subprocesses` show sampled
foreground commands from this console session; `a` filters to active work.
These reports are display data, never handles for stopping a process.

F5 opens a snapshot of the last 32 KiB written via the interactive host’s
Blood stdio layer plus skipped Auto providers. Use Page Up/Down to review,
Ctrl+C to copy, and Esc or F5 to close. **Submit Issue** opens a blank GitHub
form; review captured text for private data before sharing it. Native libraries
writing directly to OS descriptors bypass this layer.

### Package and install

`pkg_files` maps the host, workers, manifests, resources and notices directly into
`pkg_tar` or `pkg_zip`. There is no staging or archive builder in the installer.
The archive is built once; the Blood installer verifies the extracted files
and replaces the host last. Build just the archive, or verify and install it:

```sh
bazel test //tools/distribution:package_test
bazel build -c opt //tools/distribution:archive
bazel run //tools/distribution:package -- --check
bazel run -c opt //tools/distribution:package
bazel run -c opt //tools/distribution:install -- --root /path/to/empty/prefix
```

`--check` extracts the actual archive, verifies notices and bundled headers,
checks pending mise definitions without installing them, and launches each
worker both together and in isolation. On Unix it also checks discovery through
a symlink. Publishing copies the verified archive unchanged to the workspace.
On Unix the command goes under `bin/`, on Windows directly under the specified root.
