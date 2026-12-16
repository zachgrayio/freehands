# Design and iteration notes

Freehand is a native Rust port of `assistant1`. One Cargo package builds a library, a CLI and a Harbor example. The binary and example depend on the library, never the reverse.

## Code map

| Entry point | Responsibility |
| --- | --- |
| [`src/lib.rs`](src/lib.rs) | Public modules and re-exports. `runtime` and `storage` hold shared implementation details. |
| [`src/agent.rs`](src/agent.rs) | Owns the turn loop. `request` prepares and retries requests; `reply` records the response and selects the next step; `tools` executes an ordered batch. HTTP, WebSocket and steering state are private to the agent. |
| [`src/session.rs`](src/session.rs) | Owns history and rollback. `metadata` accounts for usage, `models` resolves context budgets and pricing, `input` serializes the request view, `journal` owns display history, `events` defines telemetry, `store` and `document` persist checkpoints, and `compaction` plans history changes without making network calls. |
| [`src/auth.rs`](src/auth.rs) | Chooses the provider route. Interactive login and credential rotation live in separate modules. |
| [`src/acp.rs`](src/acp.rs) | Serves editor sessions. The dispatcher hands work to the engine; the editor runner adapts tool execution to ACP. `mcp` owns client connections and child-side bridge routing. Neither `shell` nor `mcp` depends on ACP. |
| [`src/bin/freehand/main.rs`](src/bin/freehand/main.rs) | Parses arguments and starts a frontend. Terminal input, rendering, slash commands and environment loading belong to the binary. |
| [`examples/harbor.rs`](examples/harbor.rs) | Uses the library with a different implementation of `shell::Runner`. |

Module entry files sit next to directories of the same name. Keep helpers private unless another module consumes them. Integration suites use a `main.rs` per directory so adding a test module does not add another test executable.

### Ownership and memory

Borrow data during inspection. Move owned values across task boundaries and return them from a writer if the next step needs them. For example, image URLs move from the prompt through the journal writer into the transcript. `Session::input()` creates an independent JSON value for inspection; the transport instead serializes a filtered view of the transcript directly into its wire buffer.

A blocking task can outlive its caller. Such tasks share a transcript snapshot or the session lock, not the agent. Cancellation can stop admission to the request encoder. Once admitted, the encoder finishes before interruption repair mutates history. Local tool batches refer to positions in the append-only history. Stored sessions move calls into the batch because they discard the response items.

Use Serde types for the records and requests the harness constructs. The journal uses `role` to select each entry type. Telemetry uses `kind` to select its `data` payload. The model request has a typed body and transport envelope. Generate the Bash parameter schema from `shell::Args` once. Keep JSON values at open boundaries, such as editable history items and provider-specific usage details, so unknown fields survive a round trip.

The session journal defines the JSONL format once. The terminal reads only roles and display text. ACP also reads attachments, exit codes and tool output. Both frontends render records without running tools. The separate event log uses the same append writer, not the display schema.

A pending edit keeps the prior prefix and shares the live suffix until acceptance or rollback. Checkpoint encoding streams to staged files and hashes the live bytes. An unchanged file needs a bounded read, not another parsed history. The writer publishes the recovery file first and holds the session lock through the final rename. The last owner explicitly unlocks it so a duplicate descriptor in an unrelated process cannot delay reopening the session.

Before a local tool batch, publish a versioned `pending.json` without changing the editable file. Record the prefix length and the SHA-256 digest of the private recovery file, if present. Store only the new batch when the private file matches the last mirrored save. Otherwise include the complete accepted history, so an accepted edit cannot be lost. Keep the pending record until both final documents have been published. This also protects small histories if the process stops between renames.

On resume, recover the pending batch once or verify that the completed private history already includes it. If only the private document advanced, prefer it to the stale live document. Reject broken records and mismatched bases. Legacy full pre-tool checkpoints remain readable. Recover interrupted sessions with a current executable before downgrading.

Workspace scans use a shared pool of at most eight readers. Before/after snapshots independently read every candidate and reuse identical bodies through `Arc<String>`. File metadata is not evidence that content stayed the same. Compare sorted maps in one pass. The rendered diff has a size cap and a soft time budget; report partial results explicitly. The local runner pins successful absolute Bash discovery for its lifetime, honors `FREEHAND_BASH` and checks for removal before reuse. It never caches command output.

## 1. Turn engine and the design mistakes to avoid

- The terminal owns input and rendering. Bash, Git diff and stdio MCP servers use one noninteractive launcher that separates them from the controlling terminal. Redirecting standard streams alone is insufficient. This prevents accidental interference, not deliberate access by unsandboxed tools. A separate task owns the agent for the duration of a turn and returns it on completion. The terminal combines adjacent text events within a bounded frame budget. Consumers of `Control::new` must drain events concurrently or drop the receiver. No inbox lock spans an await.
- The CLI and evaluation worker default to one Tokio worker per logical CPU available to the process. `TOKIO_WORKER_THREADS` overrides that count. Set `FREEHAND_RUNTIME_STATS=1` to print aggregate scheduler counts to stderr at shutdown. Large JSON transformations run on the blocking pool, with a shared concurrency limit acquired before submission. Filesystem and subprocess waits do not need a CPU permit.
- Give the model one `bash` tool. Execute calls in order, even when a response contains several calls. Keep the call IDs. Redirect both output streams to a file, bound the preview, and use `process-wrap` to stop the command and its descendants together. Cancel the turn before restoring the terminal.
- Use `store:false` and encrypted reasoning for local memory. Strip output IDs and discard unencrypted reasoning before replay. Merge external transcript edits with new tool results. A rejected edit can roll back once on 400/422. Repair unfinished calls on interruption or resume. Keep the UI journal independent of editable context.
- In `api` mode send deltas with `previous_response_id`. Only persist the last tool-free boundary. On interrupt, discard partial server state. A mode change validates credentials first and creates a different directory. Reset also creates a fresh directory. Session headers belong to the current request or socket, not to the shared HTTP pool.
- Login uses browser PKCE, state, nonce and issuer/audience/expiry checks on the ID token received directly over TLS. Login lock waits are cancellable. Once rotation starts, a tracked task holds the lock through persistence, even if its caller leaves. Shutdown waits for these tasks. This is not a full OIDC verifier. No repository config can set credential routing or MCP servers. Snapshot discovery does not execute Git. Explicit Git diff disables fsmonitor, external diff and text conversion.

### Self-managed turns and rollback (assistant1 design mistake 22)

Local requests use the [Freehand v2 Appendix B](https://arxiv.org/html/2612.02442v2#A2) prompt template. Only the transcript path and image-part name vary. Editor bindings travel as a separate developer item. Stored sessions and isolated summary requests have no editable transcript and use separate instructions.

Bash sees the last complete model input. Before execution, the harness checkpoints the active response privately for interruption repair. After execution it validates any edit together with the entire new batch. The edited and recovery histories share the reasoning, calls, results, meter and subsequent user input. A rejected edit changes the prefix for the next model request, not the workspace. Never re-execute a command to reconstruct its result. If the process stops mid-batch, resume repairs the private checkpoint instead of trusting a partial edit.

### ChatGPT refresh (assistant1 design mistake 18)

Resolve the bearer before every request, including tool continuations and model discovery. The HTTP/2 client pools connections, not credentials. Refresh within five minutes of expiry. Acquire `auth.lock` before reading the current tokens, and keep it through atomic replacement. A peer may already have replaced a rejected bearer. In that case reuse its replacement. If replacement fails temporarily, retry the file operation without repeating the token exchange.

For plan requests, attempt transcript repair first on HTTP 400/422. A 401, empty 400 or authentication-related 400 permits one forced refresh per turn. Model discovery has its own single retry. Validation errors do not spend the refresh budget. The retry repeats only the model request, not tool execution. `auth_refresh` events identify the reason without recording credentials.

## 2. SDK and live input

Checked Rust crates including `openai-sdk` and [`async-openai` 0.43](https://docs.rs/async-openai/0.43.0/async_openai/types/responses/websocket/index.html). The latter supplies Responses WebSocket types, including `ResponseSteerEvent` and pending input stubs. It is a community SDK. The port uses its `response-types` feature, not its high-level HTTP client. `tokio-tungstenite` handles duplex I/O. `reqwest` streams plan response bytes. The SSE decoder scans only new bytes with `memchr`, including when a line crosses network chunks. The editable transcript and unknown provider fields stay in native JSON. This is Responses [WebSocket mode](https://developers.openai.com/api/docs/guides/websocket-mode/), not the Realtime audio API.

- SELF sends the full filtered history unless `--self-continuation` is enabled. Only a matching local prefix and the latest accepted response on the same OpenAI socket and lane qualify. The prefix marker lives in RAM. Edits, rollback, repair, resume, changed request settings, isolated summaries and steering invalidate or bypass the shortcut. Per-request editor bindings always use full input. Check any returned parent against the submitted ID. Only an initial, unambiguous `previous_response_not_found` error permits one full resubmission after sending a delta. Never route a late error through rollback or overflow recovery. An expired socket detected **before** sending also selects full input. `api_response` telemetry records encoded request bytes on the first segment and whether it was a SELF delta; this is not TCP traffic or a billing metric.
- `response.create` uses one persistent lane. Do not send `stream` over WebSocket. `response.steer` targets the active response ID, not the lane. Limit the client to one outstanding steer because a pre-acceptance error may lack an ID.
- Bind the response to its first supplied ID. Reject a different ID or a second terminal for an already completed response on the socket. A provider can omit `response.created` on an ordinary request. A steering successor must be explicit. Validate all tool call IDs before executing any member of the batch. Reject a missing ID, a duplicate, or an ID already present in local history.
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

An editable history does not guarantee timely pruning. Disabling rolling summaries must not disable emergency recovery. For SELF memory, count text and fixed-cost images, not opaque provider metadata. Only opt-in rolling summaries persist the measured input and fingerprints. Reuse the measurement plus new items only after validating the prefix and request identity, including on resume. Plan cuts off the async executor and never divide a tool exchange. Use a separate, tool-free request with no live steering or queued input, but propagate cancellation. Reject stale or non-shrinking replacements. Archive before saving, and retry only the rejected request once. Do not attempt to reconstruct server-managed history.

Stored response chaining is not itself an instruction to compact. Only `api` memory sends `context_management`; a WebSocket API key alone does not select this mode. Use provider input counts for the meter, never the local delta or cumulative throughput. The clean response ID and its input measurement roll back together, while billed usage remains cumulative.
