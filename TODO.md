# Freehands TODO

## Current issues

- [ ] **F1 self view:** When peered, use the same layout and fields as the peer view. Show this session's own locked files and update them as reservations are acquired and released.
- [ ] **Git changes and Undo:** Distinguish incoming changes from local edits when pulling, switching branches, merging or applying a stash. Compare repository and workspace state, not command strings. Summarize Git transitions and keep genuine edits visible and undoable. Test a fast-forward with overlapping local edits: Undo must not revert upstream work.
- [ ] **Large diffs:** Collapse long file lists into a single expandable summary with file and line counts. Keep per-file review and Undo available when expanded.
- [x] **Multiline paste:** Normalize CRLF and keep multiline Windows ConPTY input in the draft until explicit submission. Covered by a real PTY test.
- [x] **Windows peer shutdown:** Pinned iceoryx2 `fcf8b5d8` removes registered wake sockets without attempting `SetFileSecurityA`. ConPTY regression covers resumed Ctrl+C, surviving roster and final `/quit` through EOF.
- [ ] **CI caching and Nextest:** Finish rolling out `cargo nt` as the default test command. Verify Nextest 0.9.154, the full suite and repeated peer stress runs on Linux, macOS and Windows. Compare a cold build on `main` with a warm PR build to confirm compiled dependencies are reused. Verify cache invalidation after dependency or toolchain changes.

## ACP v1 editor methods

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
