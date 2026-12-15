# Design and iteration notes

This is a native port of `assistant1`, not a Python subprocess wrapper. One Cargo package contains a reusable library and a thin CLI/TUI binary. `src/agent.rs` owns one turn, `session.rs` owns history and checkpoints, `transport.rs` owns the connection, and `src/ui/` owns terminal state. Split these into separate crates only if independent consumers require different build or release boundaries.

## 1. Turn engine and the design mistakes to avoid

- The terminal owns input and rendering. A separate task owns the agent for the duration of a turn and returns it on completion. The terminal combines adjacent text events within a bounded frame budget. Consumers of `Control::new` must drain events concurrently or drop the receiver. No inbox lock spans an await.
- The CLI and evaluation worker default to one Tokio worker per logical CPU available to the process. `TOKIO_WORKER_THREADS` overrides that count. Set `FREEHAND_RUNTIME_STATS=1` to print aggregate scheduler counts to stderr at shutdown. Large JSON transformations run on the blocking pool, with a shared concurrency limit acquired before submission. Filesystem and subprocess waits do not need a CPU permit.
- Give the model one `bash` tool. Execute calls in order, even when a response contains several calls. Keep the call IDs. Redirect both output streams to a file, bound the preview, and use `process-wrap` to stop the command and its descendants together. Cancel the turn before restoring the terminal.
- Use `store:false` and encrypted reasoning for local memory. Strip output IDs and discard unencrypted reasoning before replay. Merge external transcript edits with new tool results. A rejected edit can roll back once on 400/422. Repair unfinished calls on interruption or resume. Keep the UI journal independent of editable context.
- In `api` mode send deltas with `previous_response_id`. Only persist the last tool-free boundary. On interrupt, discard partial server state. A mode change validates credentials first and creates a different directory. Reset also creates a fresh directory. Session headers belong to the current request or socket, not to the shared HTTP pool.
- Login uses browser PKCE, state, nonce and issuer/audience/expiry checks on the ID token received directly over TLS. Login lock waits are cancellable. Once rotation starts, a tracked task holds the lock through persistence, even if its caller leaves. Shutdown waits for these tasks. This is not a full OIDC verifier. No repository config can set credential routing or MCP servers. Snapshot discovery does not execute Git. Explicit Git diff disables fsmonitor, external diff and text conversion.

### ChatGPT refresh (assistant1 design mistake 18)

Resolve the bearer before every request, including tool continuations and model discovery. The HTTP/2 client pools connections, not credentials. Refresh within five minutes of expiry. Acquire `auth.lock` before reading the current tokens, and keep it through atomic replacement. A peer may already have replaced a rejected bearer. In that case reuse its replacement. If replacement fails temporarily, retry the file operation without repeating the token exchange.

For plan requests, attempt transcript repair first on HTTP 400/422. A 401, empty 400 or authentication-related 400 permits one forced refresh per turn. Model discovery has its own single retry. Validation errors do not spend the refresh budget. The retry repeats only the model request, not tool execution. `auth_refresh` events identify the reason without recording credentials.

## 2. SDK and live input

Checked Rust crates including `openai-sdk` and [`async-openai` 0.43](https://docs.rs/async-openai/0.43.0/async_openai/types/responses/websocket/index.html). The latter supplies Responses WebSocket types, including `ResponseSteerEvent` and pending input stubs. It is a community SDK. The port uses its `response-types` feature, not its high-level HTTP client. `tokio-tungstenite` handles duplex I/O. `reqwest` and `eventsource-stream` handle the plan route. The editable transcript and unknown provider fields stay in native JSON. This is Responses [WebSocket mode](https://developers.openai.com/api/docs/guides/websocket-mode/), not the Realtime audio API.

- `response.create` uses one persistent lane. Do not send `stream` over WebSocket. `response.steer` targets the active response ID, not the lane. Limit the client to one outstanding steer because a pre-acceptance error may lack an ID.
- Bind the response to its first supplied ID. Reject a different ID or a second terminal for an already completed response on the socket. A provider can omit `response.created` on an ordinary request. A steering successor must be explicit.
- Keep a recovery copy of each submitted steer until the session save succeeds. Wait for the successor's `response.created` even after a normal completion or an incomplete `steered` response. For `response.steer.pending`, execute each tool once. Fill the specified stubs and continue on the same socket with the parent ID. Do not echo the accepted prompt. On explicit rejection restore the FIFO entry. If the socket fails with a steer outstanding, return it for manual review rather than blindly retrying.
- For HTTP/2, keep reading the SSE response while the user types. Append queued messages after tool outputs. After a final reply, launch the next queued turn. Do not simulate mid-generation steering by cancelling and replaying paid calls.

A model request has a 120-second first-event deadline and a 180-second progress deadline. Transport keepalives do not count as progress. HTTP also has a separate read timeout. WebSocket writes and flushes have a 30-second deadline. A model stream is limited to 32 MiB, with a 16 MiB limit per WebSocket message. A timeout does not prove a submission failed to reach the provider.

## 3. Terminal and integrations

The bonus work includes the pinned activity and host wait indicator, responsive context and estimated cost, resume summary, block-buffered Markdown, shortcuts, file completion, scoped diff, folder trust, skills, custom commands and steering. `rmcp` handles stdio and streamable HTTP with a whole-command deadline below the default Bash timeout. The model sees a discovery note instead of every tool schema.

## Remaining work and evals

- Verify browser registration, refresh, plan support, real model steering and idle WebSocket behavior with authorized accounts. No live provider checks are part of the local test suite. No transparent retry after an ambiguous disconnect. Pricing is a prefix-based estimate, not billing data.
- The first revision does not implement session migration, native clipboard integration, `$EDITOR` launcher, or repository-level `assistant.json` overrides. `/context` prints the editable path. The terminal relies on the host for mouse selection. MCP still needs interoperability tests against real servers.
- `shell::Runner` separates local Bash from isolated benchmark execution. `examples/harbor.rs` runs the same Rust turn engine against a host-side Harbor bridge. The bridge delegates Bash to Docker and mirrors only the editable transcript and long tool outputs. See [results and methodology](EVAL_RESULTS.md) for the nine-task comparison, including verifier failures.

## Context exhaustion (assistant1 design mistake #19)

An editable history does not guarantee timely pruning. Disabling rolling summaries must not disable emergency recovery. For local memory, use reported usage plus new items until an edit or model switch invalidates the estimate. Plan cuts off the async executor and never divide a tool exchange. Use a separate, tool-free request with no live steering or queued input, but propagate cancellation. Reject stale or non-shrinking replacements. Archive before saving, and retry only the rejected request once. Do not attempt to reconstruct server-managed history.

Stored response chaining is not itself an instruction to compact. Only `api` memory sends `context_management`; a WebSocket API key alone does not select this mode. Use provider input counts for the meter, never the local delta or cumulative throughput. The clean response ID and its input measurement roll back together, while billed usage remains cumulative.
