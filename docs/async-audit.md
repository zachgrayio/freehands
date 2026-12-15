# Async and networking review — `0286d89`

Scope: the terminal, ACP, model transport, authentication, persistence, Bash, MCP and the Harbor example. This is an evaluation of one revision, not a description of fixes. **Observed** means a local probe reproduced the behavior. **Inspection** identifies a source path, not a measured incident. The probes used temporary sessions, synthetic inputs and loopback servers, not a live account.

## Implementation follow-up

The findings below describe the baseline only. See [the current design](../DESIGN.md) for the runtime, persistence and transport policies. Permanent regression tests exercise response identity, recovery of steering input, cancellation during login contention and completion of an in-flight rotation. The load probes used generated data outside the test suite.

- Six unchanged checks on the same 1 MiB message shape took 3.8–6.4 ms. A separate probe sampled first-poll latency during two actual 4 MiB turns. Its maximum was under 0.1 ms across 30 samples. This is not a synchronized worst-case measurement.
- With a 250 ms reader pause, 1, 2, 8 and 64 ACP sessions delivered all expected updates. At 64 sessions, 8,192 updates arrived and cancelling the next batch took about 60 ms. Four workers showed no clear benefit over two in this workload. A reader that never resumed triggered shutdown after about 10 seconds.
- A foreground shell that exited while its helper was sleeping returned its own exit code. The helper never wrote its delayed marker. This demonstrates cleanup, not the cause of every earlier build timeout.

These are unoptimized loopback checks, not release benchmarks or live-provider results.

## Where work runs

| Execution context | Code and implications |
| --- | --- |
| Main thread | Both `src/main.rs:78` and the independent `examples/harbor.rs:58` entry point use `#[tokio::main(worker_threads = 2)]`. Each invocation builds a multithreaded runtime with I/O and timers enabled. The entry future is driven by `block_on` on the caller, **not** by one of the two async workers. |
| TUI | `src/ui/mod.rs:278–372` pins the job and polls it alongside input and the 60 ms draw interval. The model request, key handling and draw code are not three independent tasks. If one poll takes 200 ms, input and the others can wait that long even with idle workers. Awaiting a pending future inside that pinned job normally yields back to the select loop. |
| Async workers | Spawned tasks include model discovery, credential rotation, ACP open/turn jobs, output monitoring and dependency tasks. Up to 64 concurrent ACP sessions share two workers. Two non-yielding polls can delay unrelated tasks, timers and cancellation. The main thread can still receive cancellation but cannot force another task to poll. |
| Blocking pool | Tokio 1.54.2 defaults to a maximum of 512 additional blocking threads, created on demand. `tokio::fs`, some name resolution, `spawn_blocking` scans, diffs, transcript I/O and compaction plans share this resource. This is neither a CPU concurrency target nor a bounded queue. Already-running blocking closures cannot be aborted by dropping their handles. |
| ACP pipes | `src/acp/wire.rs:20–90` uses dedicated reader/writer threads with bounded channels. This keeps indefinitely blocked pipe reads off both Tokio pools. The output watchdog itself needs a runnable Tokio worker. |

**No demonstrated circular lock deadlock.** The inbox's synchronous mutex guards short queue operations, not awaits. The session MCP slot uses `try_lock`: it intentionally keeps an async guard across a call and rejects overlap. The auth file lock serializes refresh across processes. Its long hold time is a latency and cancellation problem, not evidence of a lock cycle. Do not replace every mutex or increase worker count as a first fix.

## Reproduced findings

### 1. A stale completion can finish the wrong WebSocket turn — high

`src/transport.rs:179–285` tracks the ID from `response.created` but does not compare the terminal response ID with it. On a reused loopback socket, complete request A, then send `created(B)`, `completed(A, stale)`, `completed(B, correct)` for the next request. Turn B returned success and stored `stale`. A terminal carrying tools would enter the ordinary execution path. This fixture tests a protocol anomaly, not the frequency of such an anomaly in production.

Validate response and stream identity where provided, including deltas and steering transitions. Keep compatibility with supported providers that omit `created`. On an impossible transition discard the connection, report the ambiguity and do not automatically replay the request. Test duplicate terminals, mismatched IDs with tool calls, and legitimate multi-segment steering.

### 2. A steering instruction can disappear on disconnect — high

`src/transport.rs:70–77,207–219,261–285` removes `self.steer` when the successor is created. The text then lives in request-local state until the segments are returned to `src/agent.rs`. In a loopback turn, send `steer.accepted`, `incomplete(steered)`, successor `created`, then close before completion. The agent reported a closed connection, but the original steer was absent from the recall queue, local transcript and journal. `abort()` could no longer find it.

Track submission, acceptance, successor creation and durable recording separately. Preserve the exact instruction and its **uncertain** outcome for user review, without silently resending it. Test disconnect and cancellation at every transition, including missing or invalid acknowledgements. Existing success and rejection tests should still pass.

### 3. Transcript reads dominate unchanged edit checks — high

`src/session.rs:187–196,420–436` passes a raw file to `serde_json::from_reader`, which does not provide buffering. `Session::edits()` correctly uses the blocking pool, but the turn waits for the result before continuing. `src/agent.rs:420,557` checks at turn start and after a tool batch. Resume also reads both current and fallback files synchronously. `session::list` and `config` use similar unbuffered readers.

Use a buffered reader or read bytes once and parse a slice, balancing throughput against peak memory. Buffer the pretty JSON writer in `src/lib.rs:26–52` and explicitly flush before the existing sync and atomic replacement. Preserve edit adoption, fallback, durability and interruption semantics. Do not skip edit checks based solely on mtime. Measure release builds with large images and many small tool records.

### 4. Request preparation can occupy both workers — high under concurrent load

`Session::input` deep-clones history (`src/session.rs:314–340`); `Agent::request` builds the body before the cancellation select (`src/agent.rs:301–307`). The HTTP `.json()` and WebSocket `body.to_string()` paths encode it inline (`src/transport.rs:106,174`). `Arc::make_mut` can also copy a full saved transcript on the next append. Journal formatting, frame decoding and ACP update encoding add synchronous work.

Move **large** clone/transform/encode operations together, using an immutable snapshot, not just the final serialization. Bound CPU concurrency before submission; do not send an unlimited backlog to the shared blocking pool. Keep small requests inline if measurements justify it. Recheck cancellation before sending. A dedicated CPU pool is an option if profiling shows interference with file I/O.

### 5. Cancellation does not interrupt credential waits — high

Hold a temporary home's `auth.lock`, start a plan turn, cancel while it is waiting and release the lock after another 600 ms. The turn was still pending at 600 ms and only returned after release. No provider call was needed. `src/auth.rs:158–166` retries **all** open/lock errors 300 times at 100 ms intervals. `src/agent.rs:189,280` awaits credentials outside the cancel select. A waiter can spend around 30 seconds retrying; a holder may be waiting on a much longer exchange.

Make acquiring the lock and waiting for credentials cancellable. Retry contention only. Keep a started rotation alive through persistence, but supervise the task through shutdown. The current detached task protects against cancelling a picker, not against runtime teardown (`src/auth.rs:201–230`, `src/ui/mod.rs:257–258`). Avoid rotating twice or discarding a newly issued refresh token. Add a blocked waiter and a cancelled refresh owner to the existing rotation fixtures.

## Timing evidence

Local unoptimized build, synthetic repeated text, warm temporary storage. Ranges cover repeated runs. These are **diagnostic comparisons**, not release throughput or predictions of normal model latency.

| Probe | Current path | Comparison |
| --- | --- | --- |
| 256 user messages × 4,096 characters, 1,089,555-byte transcript | `Session::edits()` unchanged: 0.89–1.76 s | `BufReader` parse: 22–37 ms; `read` + `from_slice`: 3–7 ms. Alternatives measure loading and parsing, not the entire edit check. |
| Same message shape, one pretty JSON file including sync and replacement | Existing `atomic`: 39–83 ms | Buffered writer with flush, sync and persist: 15–35 ms |
| Two workers each performing `session.input().to_string()` on 1,024 × 4,096 characters; enqueue a trivial third task once both report starting | First poll of third task: 114–129 ms | With both preparations on `spawn_blocking`: 0.025–0.231 ms. Preparation still took roughly 115–137 ms. The improvement was scheduler availability, not faster JSON. |

## Additional risks from inspection

| Priority | Path | Risk and next action |
| --- | --- | --- |
| High | `src/transport.rs:98–148,164–205`; `src/auth.rs:99–104,140–149,232–254` | The WebSocket handshake has a 20 s deadline, reads have a 180 s per-frame wait, but create/steer sends and control-frame flushes lack write deadlines. HTTP has a 15 s connect limit and 120 s read timeout, not an overall operation deadline. Pings, SSE comments or trickle traffic can keep a request alive without model progress. Add bounded writes, distinct first-event/progress budgets, and total budgets for finite requests like discovery and token exchange. Never infer that a timed-out write did not reach the provider. |
| High | `src/ui/mod.rs:165–192,266,435–517`; `src/workspace.rs:259–278` | Slash commands are awaited outside the busy input loop. Synchronous session listing/opening, config persistence and skill discovery block the caller; even asynchronous token and Git waits leave no input branch running. `git diff` collects all output without a deadline. Use an interruptible foreground operation state, offload synchronous work, bound Git output and reap cancelled children. Stream journal replay rather than loading and rendering it in full. |
| Medium | `src/agent.rs:44–50`; `src/ui/mod.rs:285–338`; `src/ui/view.rs:190` | TUI events use an unbounded channel drained completely on ticks. A burst can monopolize a frame. Queue display clones the whole prompt queue to show three items. Batch/coalesce deltas and budget work per frame. **Do not simply await a bounded send** while the only receiver is polled by the same loop; keep the receiver independently runnable. |
| Medium | `src/ui/mod.rs:214–216,295–305`; `src/workspace.rs:172–257` | Startup indexing and per-turn scans can overlap. Cancellation during the first scan still enters the turn; a final scan/diff runs even on quit. The diff timeout is per file, not per workspace. Check cancellation between files, skip optional work on shutdown and avoid duplicate indexing. |
| Medium | `src/transport.rs:116–133`; `src/acp/updates.rs:37–94`; `src/mcp.rs:166–182` | Truncation after `text().await` does not bound the original allocation. SSE event assembly, replay lines and aggregate MCP tool pages also need independent size budgets. Enforce limits while reading, not only on final display. |
| Medium | `src/acp/mod.rs:66–109`; `src/acp/wire.rs:52–131` | One full output queue or unavailable byte permit cancels the entire connection immediately for synchronous events. Replies can wait for output space in the dispatcher, delaying input. The 10 s watchdog covers an individual blocked write, not sustained slow reads. The 3 s shutdown deadline applies to idle MCP clients, not draining turn jobs. Test slow readers, overload, EOF during auth and a panicking job. Keep protocol ordering and make overload visible. |
| Medium | `src/shell.rs:96–135`; `src/acp/servers.rs:139–194`; `src/mcp.rs:111–163` | Executable resolution, process creation and HTTP client construction can run synchronously on an async worker. `run_with_env` spawns before selecting cancellation. Recheck before spawn, measure slow filesystem lookups, and avoid rebuilding transport configuration unnecessarily. The MCP broker correctly rejects simultaneous calls to a busy slot. |
| Lower | `examples/harbor.rs:36–51` | The bridge uses the blocking pool but ignores the cancellation token. Sending a timeout field to the peer does not impose a local deadline on `read_line`. A stalled peer can keep a blocking worker alive during shutdown. Use a closeable transport and a tested supervisor deadline. |

## Follow-up and verification

1. Pin response correlation and steering recovery with regression tests before transport refactoring. Preserve the no-blind-replay policy.
2. Buffer persistence, then benchmark unchanged checks and save latency in release mode. Record polling delay separately from work duration.
3. Bound credential waits and network writes; test cancellation before and after submission, including shutdown during a rotation.
4. Separate long TUI operations from input polling. Load-test 1, 2, 8 and 64 ACP sessions with slow consumers before changing worker counts. Collect p95/p99 first-poll delay, cancellation-to-cleanup time, queue high-water marks, peak memory and time to first model event.

All 87 existing tests passed. Clippy passed with warnings denied and await-holding-lock checks enabled. The diagnostic probes are separate from those tests. Some compiler invocations printed a completion marker but their enclosing shell job later timed out. A smaller direct runner check exited normally. Investigate process-tree lifetime separately; this does not establish a Tokio deadlock.
