# Data processing and I/O review — `1c3e7b6`

Sections 1–6 describe the pre-change baseline. See [implementation results](#7-implementation-results) for measurements after the changes. **Keep JSON and Serde.** The biggest costs are repeated work: scanning a workspace twice per prompt, reading an incomplete stream line from its beginning, and processing the same history at every local step.

## Measurements and limits

Portable release builds (Rust 1.99.1), synthetic inputs, one test at a time, local temporary storage, warm cache. Probes ran against a separate source copy. Times below are medians of 7–13 iterations after warm-up unless specified. Each comparison is for its named operation, not total turn latency. No live inference, network throughput, cold disk or concurrent-session benchmark. Large histories are stress cases, not estimates of typical context size.

A separate counting allocator recorded peak **additional live requested heap** above the prebuilt fixture, not RSS, allocator overhead, reserved pages or stack. Timing runs did not use this allocator. Experimental alternatives below are partial probes, not drop-in replacements.

## 1. Stream framing before JSON parsing

[HTTP response reader](../src/agent/transport/http.rs) uses `eventsource-stream` 0.2.3. Its parser retries an incomplete line from the beginning on each chunk, and `split_off` copies the remainder after a complete line. A long line fragmented into fixed-size chunks takes quadratic time. A large chunk containing many short lines can also repeatedly copy the suffix. This work runs inside the stream poll, **before** the 64 KiB JSON offload threshold. The 32 MiB stream budget bounds bytes, not work per poll.

| One SSE data line, 16 KiB chunks | Current assembly | Complete LF lines fed to same parser |
|---|---:|---:|
| 64 KiB | 0.14 ms | 0.13 ms |
| 256 KiB | 1.62 ms | 0.47 ms |
| 1 MiB | 22.27 ms | 1.91 ms |
| 2 MiB | 84.25 ms | 3.69 ms |

The probe used ASCII data and LF terminators, no JSON decoding. It scanned new bytes with `memchr2` and checked the assembled payload length. Use a maintained incremental decoder or a bounded line adapter with a saved scan position. `memchr` can use SIMD without platform-specific code. Preserve split CRLF, bare CR, UTF-8 boundaries, BOM, comments, multiline data, empty lines, stream limits, progress deadlines and cancellation. Test small deltas and many lines per chunk too. WebSocket frames do not use this path.

[Event decoding](../src/agent/transport.rs) builds a `Value` even for tiny deltas. Parsing 10,000 synthetic text deltas took 6.42 ms versus 1.84 ms for a minimal borrowed projection. This measures parsing only; a complete implementation must still validate stream and response IDs and retain unknown provider fields where needed. Lower priority than framing.

## 2. History, disk and the wire

[Turn loop](../src/agent.rs) · [checkpoint staging](../src/session/document.rs) · [store](../src/session/store.rs) · [model input](../src/session/input.rs)

Let H be current serialized history size. In local mode, a normal tool step sends a filtered full history, writes a private pre-tool checkpoint, reads and hashes the live transcript after tools, then writes a recovery and a live file. Roughly **3H written, H read and one full wire input per batch**, excluding metadata, logs, edits, retries and the user/final checkpoints. Not three encodes: the normal final save serializes once into two files. A changed file may require another read and parse. Every checkpoint also publishes metadata. A normal batch entails five file syncs across the two saves.

For T steps growing by d bytes each, total history traffic is O(T·H₀ + d·T²) until pruning or compaction. This is cumulative work, **not quadratic resident memory**. With a fixed history cap it is linear in steps. A synthetic 4.15 MB initial wire view plus 100 small call/result/meter additions generated 416 MB of full inputs for 19.3 kB of growth. This excludes outer request fields and transport overhead.

| Local operation, 4.51 MB tool history | Time |
|---|---:|
| Encode filtered input, no transport | 2.62 ms |
| Unchanged transcript check | 2.54 ms |
| Private pre-tool save including metadata | 8.89 ms |
| Live + mirrored recovery save including metadata | 17.95 ms |
| Resume one session, matching recovery file | 14.11 ms |
| Separate 2 KiB journal append, 51 iterations | 0.084 ms |

Save times varied between runs. Raising checkpoint buffers to 64 KiB did not establish a clear win. Mirrored staging used about 0.01 MiB extra heap in this fixture. Keep streaming writes, the independent recovery file, exclusive session lock, flush/sync and publication ordering. Do not hard-link the editable file to its backup or use modification time alone as proof that an edit did not occur.

- **Low risk:** reserve a capped estimate for the next full wire buffer based on the prior comparable request, with modest headroom for growth. Encode directly via `serde_json::to_writer`. Do not perform a size-counting pass. Reset or shrink the hint after edits, compaction, mode changes or large attachments. Exclude summary and steer-only requests. Never retain every session's high-water buffer.
- **Higher impact, protocol-sensitive:** the [Responses WebSocket guide](https://developers.openai.com/api/docs/guides/websocket-mode) documents connection-local `previous_response_id` continuation with `store:false`. The normal local path does not use this. Evaluate sending only additions when the same lane still has the exact parent and local history is provably equivalent. Invalidate on edits, compaction, rollback, reconnect, resume or divergent input. Keep full local checkpoints and the existing pending-steer protocol. Only fall back on a definitive cache miss, not an ambiguous send or partial stream. Never repeat Bash. This is not available through the current HTTP/SSE path and does not imply lower token billing.
- **Higher risk, persistence:** benchmark a versioned recovery base plus a small pending-batch record instead of rewriting the full private checkpoint. It must survive an edit to the live file, loss of the process at each publication boundary, repeated edits, queued input and provider rejection. Keep the live file editable JSON. Avoid a new storage format until crash tests prove the change worthwhile.
- **Compaction:** the measured-prefix checkpoint already avoids rescanning most input during normal token estimation. Skip estimation when there is no threshold and the request is not forced. Planning counts characters more than once; cache per-item sizes only if profiles justify it. Archive copy, parse, equality check and final edit check are intentional consistency checks. Include archive retention in long-session disk budgets.

The public [Responses endpoint](https://developers.openai.com/api/reference/resources/responses/methods/create) documents JSON, [SSE](https://developers.openai.com/api/docs/guides/streaming-responses) and WebSocket operation, not gRPC, Protobuf, CBOR or MessagePack. HTTP/2 is not itself gRPC. The CLI cannot unilaterally change the wire encoding.

## 3. JSON and memory

Compared `serde_json` 1.0.157 against `simd-json` 0.19.0 with runtime detection and Serde support. Both decoded to the **same owned `serde_json::Value`**; results were checked for equality. SIMD was given a fresh mutable buffer outside the timer. Times include dropping the result. Reusing SIMD scratch trades retained memory for time. These results do not apply to a borrowed tape or a new schema.

| Pretty JSON fixture | Serde decode | SIMD decode, fresh / reused scratch | Peak heap, Serde / fresh SIMD |
|---|---:|---:|---:|
| 1.13 MB, 500 tool groups | 1.82 ms | 1.87 / 1.65 ms | not measured |
| 4.51 MB, 2,000 tool groups | 7.51 ms | 7.45 / 6.89 ms | 8.33 / 14.32 MiB |
| 3.03 MB, 6,500 short groups | 15.15 ms | 13.28 / 13.24 ms | 17.17 / 26.09 MiB |
| 4 MiB, one base64-like image string | 0.88 ms | 1.99 / 1.55 ms | 4.00 / 10.75 MiB |

A group has a Bash call, output and developer message. The longer outputs repeat a line of code containing quotes, Unicode, newline and tab 32 times. The short groups have empty outputs. The short-group DOM retained 17.17 MiB after either parser returned. `serde_json` uses `preserve_order` via the ACP schema dependency. Small maps, allocations and owned keys matter in this case. Swapping parsers does not remove the DOM.

| Filtered model input, no outer envelope | Serde `to_string` | Serde exact reserve | SIMD `to_vec` |
|---|---:|---:|---:|
| 2,000 tool groups | 2.62 ms | 2.09 ms | 2.60 ms |
| 6,500 short groups | 2.08 ms | 1.76 ms | 2.41 ms |
| 4 MiB image | 1.91 ms | 1.24 ms | 1.24 ms |

Exact reserve is a best-case reference, not a proposal to serialize twice. On repeated equal-size tool histories, using the last size took 2.14 ms versus 2.62 ms. In the image fixture the current vector grew to 8 MiB for just over 4 MiB of output; prior length plus 32 KiB used 4.03 MiB. Compact JSON reduced 4.51 MB to 4.18 MB on tool data but made almost no difference to images. Keep the editable document readable.

## 4. Workspace, searches and collections

| Path | Finding and next step |
|---|---|
| [Workspace scan](../src/workspace/changes.rs), [turn scheduling](../src/bin/freehand/ui/turn.rs) | 3,000 files × 2 KiB took 95 ms per warm scan. A fresh interactive turn normally scans before and after; queued follow-ups reuse the last snapshot. Snapshot contents are capped near 64 MiB each. Baseline, before and after can coexist. Avoid duplicate metadata work where safe. Benchmark bounded parallel reads and sharing unchanged contents before adding a persistent cache. Preserve dirty-tree and external-change semantics; do not treat a previous turn's end as the next independent turn's start. |
| Snapshot comparison | Two sorted `BTreeMap`s are traversed to build a union of key references in a `BTreeSet`, then looked up again. Merge two ordered iterators instead. For 30,000 unchanged 256-byte files: 7.31 ms and 0.92 MiB temporary heap versus 0.58 ms and zero heap for a merge counting mismatches. O(n log n) → O(n) key traversal, O(n) → O(1) auxiliary space, excluding byte comparisons and rendered diffs. Keep sorted output. |
| Changed files | `similar` line diff has a 200 ms timeout **per file**, not per scan. Unrelated large texts can approach quadratic work. Additions/deletions can count lines directly. Avoid building one large formatted diff past the display budget. Preserve exact counts and mark incomplete results if adding a global deadline. |
| [Session selection](../src/session/store.rs) | Exact resume reads all session metadata and sorts matches by recency. 100 sessions: 2.81 ms; 1,000: 27.95 ms. Reading one metadata file alone: 0.025 ms, not a complete resume. Directly open canonical full UUIDs with existing ID, cwd and lock checks. For latest use a single maximum; for prefixes filter names before opening files, retaining ambiguity checks. Sort only for the picker. |
| [Tool pairs](../src/session.rs) | `position` and ordered `Vec::remove` cost O(k²) for k simultaneous calls. For 8,000 reverse-order results: 24.54 ms versus 0.73 ms for an index prototype; 16,000: 70.55 versus 1.56 ms. Use a borrowed-ID hash map plus ordered slots, or an insertion-ordered map of ID → completion state. Preserve duplicate detection and repair order. Typical one-call batches are already cheap. |
| [Steer validation](../src/agent/transport/steering.rs), [continuation](../src/session/input.rs) | A scan of parent calls and required IDs per stub, then one reverse history search per result. Worst case O(k·parent + k² + k·history). Build an exact set of parent calls and consume each requested ID once. Map requested IDs to slots, scan backwards once and stop when filled. Preserve stub order and latest-result semantics. Keep a fast path for a single ID. |
| [File completion](../src/bin/freehand/ui/prompt.rs) | For 30,000 sorted mixed-case paths, 1.26–1.78 ms per query versus 0.28–1.01 ms with pre-folded keys and four bounded score buckets (50-run means). Only 20 results are shown. Exploit existing alphabetical order; consider reusable scratch instead of doubling stored path text. Binary search helps prefixes on a suitably sorted key, not arbitrary substrings. |
| [Viewport](../src/bin/freehand/ui/feed/render.rs), [input layout](../src/bin/freehand/ui/view.rs) | Keep cumulative row ends and `partition_point`: O(log n) lookup. With a 120 × 40 test backend, 30,000 short lines took 29 ms first layout and 0.11 ms per warm redraw. A single 200,000-character line took 4.57 ms warm; a 100,000-character draft took 2.18 ms. Warm results are 10-frame means. Cache draft height by content revision and width if large pastes matter. Avoid rewrapping extremely long rows. |

Keep `VecDeque` for steering, `HashMap` for direct session lookup, exact sets for response IDs, and ordered maps for sorted commands and editor bindings. **No Bloom filter**: most data is in memory, positive hits still need exact verification, and the expensive workspace operation needs contents, not just path membership. False positives must never cause missing outputs, skipped edits or suppressed requests.

## 5. Other I/O and next measurements

- [Journal](../src/session/journal.rs): buffered JSONL and projected TUI replay are appropriate. Flush is not a durability sync. Reopening per row is small in the measured case. Enforce compatible writer and replay size limits; a single over-limit row can prevent later replay. TUI scrollback still grows with rendered rows. Benchmark long resume and resize before adding paging.
- [ACP](../src/acp/updates.rs): image replay builds all frames for a row before acquiring output permits. The queue byte limit does not include frames waiting for admission or `Vec` spare capacity. Measure peak heap with concurrent image loads and a slow reader; try one-frame-at-a-time encoding. Keep reserved replies. Tool previews are capped, but each update resends the accumulated prefix.
- [MCP](../src/mcp/client.rs): listing serializes a page to a temporary vector for byte accounting, then builds a `Value` and filters. Use a counting writer to preserve the original byte limit and filter typed entries before conversion. Profile large bridge JSON work on async workers. No reason to rework small config maps.
- [Shell](../src/shell.rs): direct output files and bounded previews avoid full-output RAM growth. Reuse owned UTF-8 buffers or slice at character boundaries instead of constructing reversed strings. Full output on disk is not size-bounded. Separate shell launch cost from preview time before optimizing.
- [Auth](../src/auth/refresh.rs) and [storage](../src/storage.rs): retain read-after-lock and atomic token rotation. Small files are not a SIMD target. [Harbor](../evals/harbor_agent.py) is a separate evaluation path: stream local file hashes instead of `read_bytes()` and measure remote transfer time separately.

**Order of work:** fix fragmented SSE and sorted snapshot comparison; add direct exact-ID resume and linear pair/steering validation; benchmark workspace scans and capped wire reservation on representative repositories. Treat incremental WebSocket history and recovery storage as separate correctness-sensitive experiments. Measure p95 latency, bytes read/written, peak memory and cancellation delay, not just parser throughput.

## 6. RAM reuse and cache lifetime

Prefer a single cached value owned by the component that can invalidate it. A process-wide LRU is not justified by the measured workloads. A memory cap limits retention, not staleness.

### Workspace snapshots

A separate release probe split a warm scan of 3,000 files across 60 directories into cumulative stages. For 2 KiB per file, walking and reading entry metadata took about 7 ms; opening and checking each file raised that to 54 ms, reading text to 96 ms, and building a sorted snapshot to 100 ms (15 samples). **Caching path names alone misses most of the cost.**

Absolute timings varied substantially across runs. In a later run, these were medians of 11 samples each for the same fixture, with the serial baseline measured both before and after the prototypes:

| Method | Time | What it saves |
|---|---:|---|
| Serial scan following the current implementation | 280–294 ms | Baseline |
| One reader, verify and share unchanged contents | 305 ms | Retained bytes, not I/O |
| Two readers, same checks | 159 ms | Overlaps file operations |
| Four readers, same checks | 94 ms | Overlaps file operations |
| Eight readers, same checks | 65 ms | Overlaps file operations |
| Reuse by path, length and modification time alone | 24 ms | Skips reads but missed a real edit |

The prototype partitioned paths among scoped threads and shared matching text via `Arc<str>`. It checked that identical payloads shared allocations. A same-length rewrite with the original timestamp restored produced an identical metadata index but a different exact snapshot. A digest computed from freshly read bytes is reliable, but it does not save the read. Do not reuse ignore decisions, negative lookups or contents indefinitely. New files and changed ignore rules matter.

For production, benchmark a small shared concurrency budget, not a pool per session or an unbounded task per file. Preserve walk order when applying file and byte caps, bound read-ahead, check cancellation, and keep disk access off async workers. Share unchanged file bodies between the previous and new snapshots **after** exact verification. Prefer moving owned data or borrowing the baseline where possible; do not keep an extra full snapshot just for deduplication. Keep `/diff` output independent of cache eviction. A watcher may prioritize refreshes but needs full reconciliation on missed events, overflow and restart.

### Path lookup and memoization decisions

- **Bash:** the [local runner](../src/shell.rs) resolves the executable for every command. Across three release runs with no explicit override, median lookup cost was 0.86–2.77 ms (201 samples each); checking a resolved path was 0.013–0.043 ms. Launching `bash -c :` with a resolved path took 8.4–16.9 ms (31 samples; direct process launch, not full tool execution). Cache only a successful absolute resolution if the runner contract pins it for that lifetime. An unchanged PATH string does not prove an earlier candidate has not appeared. Honor explicit overrides, avoid caching failures and relative paths, and refresh on configuration changes or disappearance. Never retry a command that could have started. If exact live search precedence is required, keep resolving. Do not cache arbitrary command names inside Bash.
- **Project startup:** [root discovery](../src/workspace.rs) took about 0.10 ms even ten directories deep. Compute root and read config once per coherent initialization phase, not across trust changes. [Context discovery](../src/workspace/context.rs) visits project and cwd separately even when equal; deduplicate equal directories before reading and parsing skills. Preserve precedence. Avoid global caches of trust, instructions or MCP specs. A new ACP session may have different bindings.
- **TUI:** cache draft height by content revision and width, not by hashing the draft every frame. Keep only the current file-completion index and invalidate it on replacement. A small width-specific wrap cache is worth testing only for frequent resizes; ordinary scrollback already has a good index. The model menu already retains results; invalidate on route/account changes and allow refresh rather than retaining stale choices indefinitely.
- **History:** the measured prefix and transcript fingerprint already act as caches. If token estimates are repeatedly needed without usage feedback, memoize the estimated suffix length and count, invalidating on every rewrite, repair, model change or new measurement. Do not cache another full JSON document or let file timestamps bypass content checks. A request-size hint is cheaper than retaining encoded history per agent.
- **Connections:** retain existing HTTP pooling, WebSocket reuse and per-binding MCP clients. MCP executable lookup occurs on connection, not each call. Do not share bindings across sessions. Compute the comma-separated list of bound names once per `Bindings` if needed, never cache a per-command bridge endpoint. Keep the cross-process credential and configuration checks that enforce consistency.
- **Possible future LRU:** a byte-budgeted cache of rendered journal pages, only if long-session replay and scrollback memory prove expensive. Key by session, journal generation and byte range; include width for wrapped rows. Rebuild evicted pages from the journal. This requires a page index and replacing unbounded retained rows, not layering another cache over them. Do not evict live ACP agents or session locks as if they were disposable derived data.

## 7. Implementation results

The original results above used the portable release profile, **not** `target-cpu=native`. Repeated the baseline timing probes with native CPU targeting and ran the changed paths both ways. `RUSTFLAGS="-C target-cpu=native"` allows LLVM to use features detected on the build host; it does not guarantee vector instructions in any particular loop. Distribution defaults are unchanged. Timings from separate runs are approximate, especially for disk operations.

| Synthetic operation | Baseline native | Changed native | Changed portable |
|---|---:|---:|---:|
| Frame one 2 MiB SSE line in 16 KiB chunks | 83.82 ms | 1.46 ms | 1.67 ms |
| Validate 16,000 reverse-order results | 70.20 ms | 2.05 ms | 1.96 ms |
| Compare 30,000 unchanged paths | 7.34 ms | 0.36 ms | 0.38 ms |
| Exact resume among 1,000 sessions | 28.68 ms | 0.15 ms | 0.15 ms |
| Scan 3,000 files of 2 KiB | 93.56 ms | 30.46 ms | 30.78 ms |
| Redraw with a 100,000-character draft | 2.20 ms | 0.13 ms | 0.12 ms |
| Redraw the end of a 200,000-character line | 4.44 ms | 0.07 ms | 0.06 ms |

These are component probes, not complete turns. The new map comparison used shared bodies. The native scan prototype took 95.5, 59.5, 36.0 and 26.2 ms with 1, 2, 4 and 8 readers respectively. The production implementation uses ordered batches of 32 on a shared bounded Rayon pool; the 16-file warm scan took 0.77 ms. The TUI measurements average ten warm redraws. First layout still has to wrap the full line. The deep-scroll cache holds at most one visible rectangle of 8,192 cells, keyed by row, scroll offset, palette and geometry.

A separate native allocation probe measured 6.19 MiB of additional peak live heap for an independent second snapshot versus 0.23 MiB for a verified identical rescan. The 4.15 MB input encoder used one allocation with a size hint rather than 16. No serialized history is retained. Decoding the tool fixture into an owned JSON tree still peaked at 8.33 MiB.

A scratch session starting with 2,000 tool groups then appended 100 small batches. Serializing just the model input view each step produced **416,401,440 bytes total** with full history, or **31,390 bytes total** using a simulated eligible parent each time. This excludes model instructions, tools and the transport envelope. These were local encodes, not network calls. The feature is opt-in; an edit or a missing parent makes the next request larger. No live provider latency, cache hit rate or token savings are inferred.

The same 100 saves wrote 20,586 bytes of pending records and **read 453,176,110 bytes of recovery bases** for verification. The optimization removes a full pre-tool write, not the final two-document publication or the linear verification read. A 4.51 MB base with a small call needed a 202-byte suffix. The private save took about 4.8 ms native and 5.1 ms portable; the original full save varied substantially. Crash tests cover interrupted and completed batches, publication between renames, corruption, edited prefixes and rollback. They simulate file states, not physical power loss.

For ACP, one local release process replayed four 1 MiB image strings and a text entry per session. The reader paused for 400 ms and then waited 2 ms per frame. Peak working set was 25.7, 55.0 and 95.6 MiB for 1, 8 and 16 simultaneous loads respectively, including roughly 10 MiB at startup. Image and text order was checked per session. These are process measurements, not queue limits. The reader gate limits concurrent oversized rows to two. The separate reply reserve and output watchdog remain in force.

**Decisions:** keep exact indexed lookup, the verified snapshot pool, bounded layout caches and the versioned pending record. Retain `serde_json` and the provider-measured token prefix. A projection benchmark does not cover response correlation and extension handling. A second transcript representation would duplicate retained data or require a new compatibility layer. A journal page LRU would need durable offsets and scroll anchoring; warm redraw already costs about 0.12 ms for 30,000 short lines. Revisit paging for measured retention pressure, not redraw speed. No global filesystem cache, Bloom filter or unconditional native build flags.

## 8. Correctness and allocator follow-up

**SELF continuation.** A live API-key WebSocket probe with `store:false` recalled a synthetic value on the next request. Replacing the editable history forced full input, and the answer used the replacement value. A second fixture returned a fixed tool result without executing the requested command. The next request sent a delta and used that result. These checks establish that the route works for those examples. They do not establish a universal hit rate, lower latency or semantic equivalence across providers. Keep full input by default. Loopback tests cover failure and cancellation paths without depending on a live service.

**Recovery.** Keep a pending record for all local tool batches, including small inputs. The private file can already contain the completed batch while the visible file still holds the old input. Without a record spanning both renames, resume could choose the stale input. A verified mirror permits a suffix; divergent histories need a complete pending snapshot. The large-history measurements above cover the suffix path.

**Allocator.** In a separate Linux release build with `-C target-cpu=native`, compare the system allocator with `tikv-jemallocator` 0.6.1 as Rust's global allocator. Alternate the order, discard a warm-up pair, then take medians of five fresh processes per variant. Time the loop only. Peak RSS is the process high-water mark, including fixture creation, not live heap. All workloads checked their results.

| Workload | System ms | jemalloc ms | System peak MiB | jemalloc peak MiB |
|---|---:|---:|---:|---:|
| Resume and materialize input, 25 × 2,000 tool groups | 240.6 | 210.9 | 25.6 | 52.8 |
| Eight concurrent sessions, each 18 × 1,000 groups | 120.3 | 90.5 | 65.1 | 77.0 |
| Replay 25,000 journal entries 24 times | 132.6 | 136.7 | 16.5 | 30.3 |
| Rescan 2,000 files 15 times with one change per scan | 307.6 | 300.1 | 8.5 | 9.9 |

The transcript loops open the saved session, call `Session::input()` and serialize the result. They exercise allocation-heavy materialization, not the transport's borrowed serializer or a complete model turn. The largest time reduction was in the concurrent loop. Peak RSS increased in every fixture. Keep the system allocator; no production dependency or architecture-specific flag is needed.
