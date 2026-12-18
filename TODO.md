# Freehands TODO

## Current issues

- [ ] **Git changes and Undo:** Treat verified incoming Git changes as a new baseline, not session edits. Compare repository and workspace state, not command strings. Cover pulls first, then switches, merges and stash operations.
  - A clean pull by the user (idle or mid-turn) or by Freehands must not produce a file list, changes card, file/line totals, peer edit notification, ACP edit diff or Undo action for upstream changes. Collapsing the list is not enough. Keep normal command output and surface conflicts.
  - Test a 5,000-file fast-forward from both sources, including during a running command. A subsequent one-file edit should show only that edit, even on a pulled path. Undo must preserve upstream content and pre-existing local work; withhold Undo when attribution is uncertain.

## CI and Nextest

- [x] **Rollout:** `cargo nt` is the shared local and CI test command. CI pins Nextest 0.9.154 and caches Cargo downloads and compiled dependencies.
- [x] **Warm builds:** Verified cache restores on Linux, macOS and Windows. Linux and macOS recompiled only `freehands`. On Windows, fetch dropped from 48s to 23s and compilation from 7m 01s to 1m 46s.
- [x] **Cache on failure:** Enabled `cache-on-failure: true` on all three platforms so a failed test does not skip the dependency cache save.
- [ ] **Verify cache on failure:** On the next failed run with a new cache key, confirm that the cache was saved and a subsequent build restores it.
- [ ] **Windows capacity repeats:** Re-enable the extra 16/12/16-agent runs after resolving unsettled writers during join and missing shutdown acknowledgements. The regular Windows suite still runs `concurrent_agents` once. Linux and macOS retain all repeats.
- [ ] **Windows incremental rebuilds:** Check why `aws-lc-sys` and its dependents recompile on a cache hit.
- [ ] **Superseded PR runs:** Cancel older runs for the same PR using Actions concurrency. Keep `main` cache-seeding runs independent.
- [ ] **Windows test performance:** Profile the suite and capacity repeats separately from compilation. Replace unnecessary waits with event-driven synchronization.
- [ ] **After merge:** Verify that `main` seeds a cache reusable by a different PR. Confirm cache key changes on toolchain updates. The iceoryx2 repin already changed the dependency key on Linux and macOS.

## Completed fixes

- [x] **Large diffs:** Inline and turn diffs with eight or more file or notice rows start as one expandable summary. File counts, additions, deletions and separate notice counts remain visible. Expanding restores per-file review and Undo; the footer hides the list without resetting open files.
- [x] **F1 self view:** When peered, F1 uses the F2 layout with the local session ID, activity, live file reservations and shared note or task. Solo F1 retains the note size display. Covered by drawer and worker tests.
- [x] **Reservation errors:** Show invalid edit paths without labeling them as peer conflicts.
- [x] **Multiline paste:** Normalize CRLF and keep multiline Windows ConPTY input in the draft until explicit submission. Covered by a real PTY test.
- [x] **Windows crash recovery:** iceoryx2 `1bac110ec` treats missing optional type-definition directories as not found without changing ACLs. The ACP forced-restart test checks recovery diagnostics through exit.
- [x] **Windows peer shutdown:** iceoryx2 `1bac110ec` removes registered wake sockets without attempting `SetFileSecurityA`. ConPTY regression covers resumed Ctrl+C, surviving roster and final `/quit` through EOF.

## ACP v1 editor methods
- [x] Send verified first-party command diffs and file locations with ACP tool results, including historical `session/load` replay.
- [x] Send live peer `shared.md` and completed edit summaries plus turn-level external change notices only to clients advertising `session.notices`.
- [ ] Verify native file diff rendering in RustRover Air and check whether it advertises `session.notices`. Both wire paths are covered by offline ACP tests.
- [x] JetBrains IDEA MCP working in RustRover (user reported).
- [x] Conversation reconnects after IDE restart (user verified).

- [x] **Reconnect:** Reuse idle sessions with matching folder and MCP bindings, retry a contended lock for up to three seconds, and keep exclusive ownership. Repeated close/delete succeeds. Missing sessions, busy sessions and held locks no longer look like authentication failures. Covered by real stdio process handoffs and forced restarts.
- [x] Advertise and implement `session/list` (absolute cwd filter, pagination), `session/resume` (no history replay), and `session/close` (cancel active work, close MCP clients, release the lock before replying).
- [x] Support `session/set_title` for open and closed sessions, and `session/delete` via recoverable trash. Reject partial IDs and respect locks held by other sessions.
- [x] Return model and reasoning effort selectors on new, load and resume. Validate and persist `session/set_config_option` without changing memory mode. Report credential configuration via read-only `auth/status` without network calls or secrets.
- [x] Exercise the above over real stdio, including invalid requests, cancellation, reopening and journal replay. Document capability boundaries: CLI login/logout, memory changes that require fresh sessions, and experimental methods such as `session/fork` are not editor operations.

## Reference test coverage

Reference: upstream Freehand at `e1ba24d`, not `assistant1`. The reference has 151 `tests/test_*.py` files and 1,395 `def test_...` definitions before parametrization. This is an inventory, not a pytest run or a line-coverage percentage. The original comparison expanded the Rust suite from 16 to 36 passing tests. Some cover multiple Python assertions. **This is not full parity.**

See [development checks](README.md#development) for focused and full test commands. The Rust suite uses temporary files, Bash and loopback servers. It does not need real accounts, Docker, a browser or paid model calls.

## Shared behaviors covered locally

| Reference tests (partial matches) | Rust coverage |
| --- | --- |
| `runtime`, `empty_replies`, `failures`, `transport`, `steering`, `tool_descriptions` | `tests/protocol/`: WebSocket create/steer/commit, tool boundary, no duplicate execution, rejection, empty answer budget and reset, refusal, malformed arguments, encrypted reasoning replay, cache affinity, accounting, rollback, stored cancellation. `src/agent/transport/tests/mod.rs`: HTTP/2 SSE and queue retention. |
| `runtime`, `hardening`, `invalid_session_metadata`, `pricing_display` | `tests/state/`: malformed and bare-list edits, image item replay, resume repair, lock exclusion, interrupted save, metadata isolation, known and unknown costs. |
| `auth`, `model_discovery`, `trust`, `inputs`, `file_index_paths`, `usercommands`, `skill_disable_model_invocation` | `tests/state/`: login routing and hints, plan visibility and API model lists, root-scoped trust, ignored files, Unicode/spaces, manual skill flags, command frontmatter. |
| `runtime`, `hardening` | `src/shell/tests.rs`: actual timeout, bounds, shell discovery, bounded preview with head and tail. |
| `terminal_safety`, `tui*`, `queue_withdrawal`, `wrap` | `src/bin/freehands/ui/` and `tests/state/`: terminal escape removal, split Markdown fences, completion at cursor, Esc priority, FIFO and newest-message recall. Not arbitrary withdrawal by ID. |
| `acp`, `acp_mcp` | `tests/acp/`: real stdio CLI, validation, model, command and MCP cancellation, concurrent sessions, EOF cleanup, media replay, isolated HTTP and reusable stdio MCP. |
| `mcp` | `tests/mcp.rs` and `tests/state/`: real CLI config round trip and discovery without server credentials. Not server interoperability. |

## Next local cases (no provider account needed)

- [ ] Peer IPC privacy: verify owner-only access to shared memory, IPC directories and wake endpoints (Unix ownership and permissions; Windows ACLs). Disable private transcript excerpts when access cannot be verified, even with sharing enabled. Test both opt-in paths and a second OS user. Service names and targeted RPC do not authenticate the reader.

- [ ] `retry`, `upstream_faults`, `transport`, `failures`, `steering`: test early EOF, malformed events, 429/5xx budgets, output-limit continuation, delayed/lost steer acknowledgements and HTTP fallback. Do not blindly replay a paid request or a side effect on ambiguous disconnect. The current empty-answer retry applies to completed responses only.
- [ ] `runtime`, `context_window`, `image_recovery`, `inputs`: per-submission step limits, image-aware size estimates, image file detection and validation, rejected image removal. A transcript image item is not an attachment pipeline.
- [ ] `trust`, `hardening`, `worktree_files`: exercise real Git worktrees, ignored-but-tracked files, fsmonitor isolation, shell selection, child environment and descendant cleanup across platforms. The Rust index uses ignore rules, not the Git index.
- [ ] `model_efforts`, `model_metadata`, `meter`, `pricing_display`: model-specific constraints, gateway aliases, price tables and context display across terminal widths.
- [ ] `interactive`, `terminal*`, `tui*`, `fullscreen`, `queue_withdrawal`: headless screen and PTY flows for busy input, keyboard shortcuts, resize, quit during a tool, duplicate queued messages and terminal restoration. Test persisted history independently from the mutable transcript.

## Larger fixtures and integrations deferred

- [ ] `auth`, `signin_refresh_during_discovery`: inject an isolated OAuth issuer for callback state, nonce mismatch, registration reuse, scope rejection, concurrent refresh rotation, revocation and terminal refresh failure. Keep real tokens away from fixtures. Verify real ChatGPT login and API steering separately only with authorization.
- [ ] `mcp*`, `acp_mcp`: stdio and streamable HTTP mock servers for pagination, JSON/SSE completion, binary attachments, closed stdout, stderr pressure, timeout and crash cleanup. Verify live editor integration separately.
- [ ] `snapshots`, `snapshot_*`, `rewind_preview`: repository checkpoints, restore, stale locks and multiple worktrees require a snapshot backend. In-memory turn diffs are not durable checkpoints.
- [ ] `web_*`, `desktop_*`, `browser_*`, `server`, `daemon`, `workbench`, `no_project`, `gitflow`: no corresponding browser, Electron, daemon, server or workbench surface in this Rust CLI. Do not install these stacks just to run upstream tests.
- [ ] `providers`, `provider_*`, `anthropic_*`, `azure`, `bedrock`, `chat_images`, `copilot*`, `vertex`, `connections`, `limits`, `service_tier`: other providers, profile catalogs, SDKs and account-specific features are outside the current OpenAI Responses port.
- [ ] Packaging, brand assets, npm audits, CI and release workflows are specific to upstream. Add Rust-native release checks when distribution is in scope.
- [x] Run the [nine-task Harbor comparison](EVAL_RESULTS.md) against the historical Python and Codex baselines.
- [ ] Pin working verifier dependencies for the two QEMU tasks before repeating those tasks. Keep repaired-verifier results separate from the original comparison.
