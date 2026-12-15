# Design and iteration notes

This is a native port of `../assistant1`, not a Python subprocess wrapper. One Cargo package contains a reusable library and a thin CLI/TUI binary. `src/agent.rs` owns one turn, `session.rs` owns history and checkpoints, `transport.rs` owns the connection, and `src/ui/` owns terminal state. Split these into separate crates only if independent consumers require different build or release boundaries.

## 1. Turn engine and the design mistakes to avoid

- Use one Tokio runtime, not a thread per core or per request. A turn has one owner. The UI polls input, a throttled refresh timer and the turn concurrently. Only the recallable FIFO needs a short synchronous lock. No queue lock spans an await. Workspace scans, diffs and atomic transcript serialization run on the blocking pool.
- Give the model one `bash` tool. Execute calls in order, even when a response contains several calls. Keep the call IDs. Redirect both output streams to a file, bound the preview, and use `process-wrap` for process groups or Windows jobs. Cancel the turn before restoring the terminal.
- Use `store:false` and encrypted reasoning for local memory. Strip output IDs and discard unencrypted reasoning before replay. Merge external transcript edits with new tool results. A rejected edit can roll back once on 400/422. Repair unfinished calls on interruption or resume. Keep the UI journal independent of editable context.
- In `api` mode send deltas with `previous_response_id`. Only persist the last tool-free boundary. On interrupt, discard partial server state. A mode change validates credentials first and creates a different directory. Reset also creates a fresh directory. Session headers belong to the current request or socket, not to the shared HTTP pool.
- Login uses browser PKCE, state, nonce and issuer/audience/expiry checks on the ID token received directly over TLS. A file lock serializes token rotation. This is not a full OIDC verifier. No repository config can set credential routing or MCP servers. Snapshot discovery does not execute Git. Explicit Git diff disables fsmonitor, external diff and text conversion.

## 2. SDK and live input

Checked Rust crates including `openai-sdk` and [`async-openai` 0.43](https://docs.rs/async-openai/0.43.0/async_openai/types/responses/websocket/index.html). The latter supplies Responses WebSocket types, including `ResponseSteerEvent` and pending input stubs. It is a community SDK. The port uses its `response-types` feature, not its high-level HTTP client. `tokio-tungstenite` handles duplex I/O. `reqwest` and `eventsource-stream` handle the plan route. The editable transcript and unknown provider fields stay in native JSON. This is Responses [WebSocket mode](https://developers.openai.com/api/docs/guides/websocket-mode/), not the Realtime audio API.

- `response.create` uses one persistent lane. Do not send `stream` over WebSocket. `response.steer` targets the active response ID, not the lane. Limit the client to one outstanding steer because a pre-acceptance error may lack an ID.
- Acceptance transfers ownership but does not commit input. Wait for the successor's `response.created` even after a normal completion or an incomplete `steered` response. For `response.steer.pending`, execute each tool once. Fill the specified stubs and continue on the same socket with the parent ID. Do not echo the accepted prompt. On explicit rejection restore the FIFO entry. If the socket fails with a steer outstanding, return it for manual review rather than blindly retrying.
- For HTTP/2, keep reading the SSE response while the user types. Append queued messages after tool outputs. After a final reply, launch the next queued turn. Do not simulate mid-generation steering by cancelling and replaying paid calls.

## 3. Terminal and integrations

The bonus work includes the pinned activity and host wait indicator, responsive context and estimated cost, resume summary, block-buffered Markdown, shortcuts, file completion, scoped diff, folder trust, skills, custom commands and steering. `rmcp` handles stdio and streamable HTTP with a whole-command deadline below the default Bash timeout. The model sees a discovery note instead of every tool schema.

## Remaining work and evals

- Verify browser registration, refresh, plan support, real model steering and idle WebSocket behavior with authorized accounts. No live provider checks are part of the local test suite. No transparent retry after an ambiguous disconnect. Pricing is a prefix-based estimate, not billing data.
- The first revision does not implement the Python project's Harbor adapter, migration, native clipboard integration, `$EDITOR` launcher, or repository-level `assistant.json` overrides. `/context` prints the editable path. The terminal relies on the host for mouse selection. MCP still needs interoperability tests against real servers.
- **Deferred: no evals run.** Follow `../assistant1/EVAL.md` in a later iteration. First extract the shell runner behind a host-controlled execution interface for isolated Harbor workspaces. Keep credentials on the host. Compare Rust self vs API memory and the Python baseline with identical tasks, model, effort, timeout and tool limits. Record task success, duration, first-token latency, cached/uncached input, output, cost, tool count, recovery and interruption failures. Separate transport effects from memory effects. Start with a small smoke set only after approval.
