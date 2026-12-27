# Freehands in Blood — development preview

The native host is **not** the release binary. Use a disposable workspace and profile;
`//:freehands` and the distribution targets remain the reference implementation.
Run these from the repository root:

```sh
bazel test //blood:test //blood:workers_test
bazel test //tests:blood_acp //tests:blood_state //tests:blood_mcp //tests:blood_protocol //tests:blood_peer_stress
bazel run //blood:freehands -- worktree list  # status, active and recent sessions
bazel run //blood:freehands -- sessions list --all
bazel run //blood:freehands -- sessions export ID --html
bazel run //blood:freehands -- sessions check ID   # inspect SELF recovery, no writes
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

### Run a direct notebook

`//blood:freehands` alone has no bundled workers. To try the same payload used
by `//blood:workers_test` on a Unix host:

```sh
bazel build //tools/distribution:blood_archive
preview=$(mktemp -d)
tar -xf "$(bazel cquery --output=files //tools/distribution:blood_archive)" -C "$preview"
printf '%s\n' '[{"action":"eval","code":"const x = 21"},{"action":"eval","code":"x * 2"}]' |
  "$preview/freehands" --home "$preview/profile" notebook javascript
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

`guidance.blood` builds the exec, TUI and ACP workspace context from the saved
trust decision for the physical project root. Personal guidance is always
considered. Only trusted projects contribute nested AGENTS.md and CLAUDE.md
files and local skills or commands. Manual skills remain in the command
index without advertising their bodies. The command picker is not ported yet.

### Interactive chat and notebooks

With the extracted preview, a trusted Responses server, and a test API key
in `OPENAI_API_KEY` for this loopback example:

```sh
"$preview/freehands" --home "$preview/profile" --auth api --base-url http://127.0.0.1:8080/v1 --tool bash tui
"$preview/freehands" --home "$preview/profile" --auth api --base-url http://127.0.0.1:8080/v1 --gui
```

With no subcommand, the preview opens terminal chat. Add `--gui` to open
one native chat window. Both use the same dispatcher, session, worksheets,
rendered grid and keyboard handlers; the window does not run a PTY. Use
Ctrl (Command on macOS) with `+`, `-`, or `0` to zoom or reset; use the same
modifier with `V` to paste. `/copy` uses the native clipboard. Worker messages
wake the event loop even when there is no input. Multi-workspace desktop
navigation is not implemented yet.

[Desktop conversation](../docs/images/blood/window.png) ·
[Live worksheet](../docs/images/blood/window-worksheet.png)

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

## Migration gates

The Rust suites remain enabled. The starting tree at `ed6413c` contains 771
Rust `#[test]` / `#[tokio::test]` declarations (not a coverage percentage).
Do not switch the release binary or discard the reference tests based on a
successful build of this preview. Check behavioral compatibility in particular:

* Session locks, staged live/last-good documents and pending suffixes, SELF edit
  rollback, clean API boundaries, compaction, usage and pricing.
* Model streams, prompt assembly, cancellation, ACP and code-mode v1 workers;
  provider selection, explicit mise installation and supervised jobs.
* Protocol 2 live roster, IPC, reader and writer reservations, dead-owner
  recovery, surviving processes, capacity stress and mixed-host operation.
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
not represented as submodule commits. Unlike the interactive host, the disposable runner
does not retain history for undo.

### Local model turns

`ask MODEL --port N` sends a UTF-8 prompt from stdin to a **trusted local**
Responses server at `http://127.0.0.1:N/v1/responses`. It does not use the
profile's sign-in, send an API key, follow redirects, or write session history by default.
This disposable HTTP fixture stays local. For verified remote WebSockets use
`exec`, `tui` or `acp`. Neither protocol is Chat Completions.

```sh
printf '%s\n' 'Explain why leaves change color.' | \
  bazel run //blood:freehands -- ask local-model --port 8080
```

The default has no tools. **`--allow-tool NAME` authorizes the server to run
arbitrary code as you.** Only use it with a trusted provider and server. Use the
extracted preview above for bundled code modes. Each turn uses a temporary
working directory, not a sandbox. A persistent interpreter can span multiple
model requests within that turn. No managed jobs or project access controls
are provided. A completed call's output (up to 64 KiB) is returned to the model.

The host sends `store:false` history, strips server-only IDs, preserves call IDs,
and accepts calls only from a correlated `response.completed` event after
validating the whole batch. It does not retry incomplete streams or calls.
Responses are capped at 32 MiB (also subject to the HTTP package's SSE limits),
with at most 32 requests and 128 calls per turn. `//blood:workers_test` runs a
local fixture through the extracted executable and two real JavaScript cells,
including response streaming, history replay and persistent bindings.

Add `--save` to record the turn in a **new** SELF session. The host prints its
UUID to stderr. The caller's directory is the session's listing location;
worker files are still temporary and are not saved or restored. This option
persists prompts, model responses, code and worker output in the selected
profile. Use `--home DIR` to keep experiments separate.

The writer creates a private directory and owns `session.lock` until exit.
`session.json` is published only after the initial public journal and private
transcript mirrors. Each batch of calls gets a `pending.json` anchored to the
previous `last_good.json` before execution. Both paired checkpoints are
published before clearing pending. A detected edit stops the turn rather than
adopting a different history. This disposable `ask` fixture does not resume
existing sessions, merge live edits, or estimate prices. `sessions check`
can inspect a saved session without writing it. The archive test also reads,
checks and exports the new session.

### Compatibility tests and registry commands

`//tests:blood_acp`, `//tests:blood_state`, `//tests:blood_mcp` and `//tests:blood_protocol` compile the
**original Rust tests** with the Blood executable as the host. Their case lists
in `tests/BUILD.bazel` describe exactly which CLI contracts are covered; the
original reference suites still run in full. [Peer stress](../tests/peer_stress/README.md) also runs against a test-only entry point over the same native lane, watch and reservation calls. Windows uses the same `_windows`
wrappers as the reference tests. Prefer these tests over new preview formats.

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

Unlike the disposable `ask` fixture, `exec` permits **unsandboxed execution in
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
limit per live provider. Disposable `ask` and `notebook` still disallow jobs.
On Unix each job has a `--internal-job` supervisor with the same stdin lease,
startup and completion frames, timeout grace and child accounting as the
reference. Linux also adopts detached descendants. Windows uses the runtime's
Job Object. Completed jobs append `notebook_job` events to `events.jsonl`.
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
not yet a replacement for the production host. ACP tests use the complete shared suite,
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
Revised patches are replayed from the journal after restart. Mixed project
Git transitions still need parity testing.
Use a separate profile and workspace, not concurrent agents on a real project.

## Interactive worksheets

In chat, click a cell to expand its source and output. `/notebook` switches
between individual cells and grouped tasks without resetting the interpreter
or changing the tools sent to the model. The **Environment** dock shows live
bindings by provider. Click a provider to fold it or type in the filter to
narrow the list. Select a row in **Cells** to open the corresponding source.
Drag the divider to resize the dock, or click it to collapse it.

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

### Package and install

`pkg_files` maps the host, workers, manifests, resources and notices directly into
`pkg_tar` or `pkg_zip`. There is no staging or archive builder in the installer.
Both hosts share the same mappings and the same standalone Blood verification
and installation tool. For the Blood host:

```sh
bazel test //tools/distribution:package_test
bazel run //tools/distribution:blood_package -- --check
bazel run -c opt //tools/distribution:blood_package
bazel run -c opt //tools/distribution:blood_install -- --root /path/to/empty/prefix
```

`--check` extracts the actual archive, verifies notices and bundled headers,
checks pending mise definitions without installing them, and launches each
worker both together and in isolation. On Unix it also checks discovery through
a symlink. Publishing copies the verified archive unchanged to the workspace.
Use a separate prefix for preview installs. On Unix the command goes under
`bin/`, on Windows directly under the specified root. The unprefixed package
and install targets still select the Rust release host.
