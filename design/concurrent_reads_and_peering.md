# Spec & Implementation Plan: Concurrent Reads & Same-Workdir Session Peering

## 1. Overview & Motivation

Today, every Freehand session runs `bash` tool calls strictly sequentially (`src/agent/tools.rs`) even though `parallel_tool_calls: Some(true)` is enabled (`src/agent/request/body.rs`), and two Freehand sessions started in the same working directory have no awareness of each other:

1. **Unnecessary serialization of reads:** When the model batches several independent read/search commands (`rg`, `cat`, `git log`, `ls`), each waits for the previous command and its surrounding `undo.rs` Git checkpoint before starting.
2. **Blind collisions across same-folder sessions:** Two concurrent sessions in one workspace cannot see each other's active edits or intent. They can silently overwrite each other's changes, misattribute a peer's edits into their own `/diff` and inline previews, and leave stale context behind once a peer exits.

This is the v1 specification for local session IPC and concurrent reads. Implement these before [worktrees](worktree.md). Worktree lifecycle operations will consume the admission and attribution rules defined here.

* **Part A — AST-Vetted Concurrent Read Waves (`brush-parser`):** Partition `parallel_tool_calls` batches into parallel read waves and serial write waves using `brush-parser` + a compact fail-closed read-command allowlist (<0.1 ms per command, zero solo schema/prompt changes, pure Harbor A/B benchmarking) while collapsing `Live` checkpoints to one per read wave.
* **Part B — Pure `iceoryx2` Same-Workdir Peering:** Peers coordinate entirely through [`iceoryx2`](https://docs.rs/iceoryx2/0.10.1/iceoryx2/) shared memory—one workspace `roster` Blackboard whose exclusive `Writer` serves as the short admission and membership gate (proposal pending crash-recovery verification in §4.1), one per-session Blackboard for path-granular reservations and vector-clock freshness, `bus` + `wake` + optional per-peer RPC, and an optional session-local `shared.md` note beside `transcript.json`. **No `claims.json`, no `claims.lock`, and no third process, broker, daemon, or elected leader.** Existing Git snapshots (with their private `freehand.lock`) and session records preserve durable change evidence.

---

## 2. Goals & Non-Goals

### Goals
* **Solo fast path:** Before first contact, preserve the Bash schema, prompt and continuation behavior even with `--parallel-reads`. After registration, park the IPC worker without peer polling, periodic writes or a directory watcher. See §6 for performance targets.
* **Automatic participation:** Register TUI and ACP sessions for their resolved working directory. Isolated runners such as `examples/harbor.rs` bypass the peer subsystem entirely. If registration or locking fails, report degraded coordination and do not silently admit a competing writer.
* **Safe concurrency for reads:** Commands with no declared file edits run concurrently across peers without blocking; opting in with `--parallel-reads [N]` also runs contiguous AST-vetted read waves concurrently within a single session's batch (including clean Harbor A/B benchmarks with identical prompt & tool schema).
* **Prevent stale declared edits:** Check active Blackboard reservations and vector-clock freshness before spawning a declared write. Never lock repository source files.
* **Verify changes:** Model intent, notifications, `shared.md` notes, and scheduling classifications are hints. Verify workspace versions with Git. An observed change alone does not prove who made it.
* **Ephemeral local context:** Put the peer digest and new/changed `shared.md` notes at the tail of local model input, not in the static prompt or saved transcript. See §4.6 for exit warnings and API-mode history.
* **Cross-platform parity:** Must work cleanly on Windows (case-insensitive paths, mandatory lock semantics, `JobObject`) and Unix (`setsid`, POSIX locks, case-sensitive paths).

### Activation Matrix (Automatic Peering + `--parallel-reads`)

| Runtime state | `--parallel-reads` | Tool schema & peer advisory (`editing?: string[]`) | Local intra-batch concurrent reads (`brush-parser` AST) | Cross-peer concurrent reads |
| --- | --- | --- | --- | --- |
| **Solo** (1 session in `cwd`) | **Off** *(default)* | **`TOOLS_BASE`** (0 extra tokens) | **Off** (serial) | N/A |
| **Solo** (1 session in `cwd`) | **On** (`N > 1`) | **`TOOLS_BASE`** (0 extra tokens; pure Harbor A/B!) | **On** (up to `N` AST-vetted reads) | N/A |
| **Peered** (2+ sessions in `cwd`) | **Off** *(default)* | **`TOOLS_ADVISORY`** (always on via peer bus) | **Off** (serial within each session) | **On** (reads never block peers) |
| **Peered** (2+ sessions in `cwd`) | **On** (`N > 1`) | **`TOOLS_ADVISORY`** (always on via peer bus) | **On** (up to `N` AST-vetted reads) | **On** |

The solo rows describe sessions that have not yet peered. After first contact, the advisory schema remains latched until compaction or reset (§3.1). Presence, not the schema latch, controls the claim path and live digest.

```mermaid
flowchart TD
    S{"Session state"} -->|"Solo + --parallel-reads OFF"| B["TOOLS_BASE (pure Freehand v2, serial calls, 0 overhead)"]
    S -->|"Solo + --parallel-reads ON"| A1["TOOLS_BASE (pure Freehand v2, brush-parser parallel read waves, 0 schema overhead)"]
    S -->|"Peered (2+ sessions in cwd) + --parallel-reads OFF"| A2["TOOLS_ADVISORY (writes-only editing?, peer claims + tail digest, serial intra-batch)"]
    S -->|"Peered (2+ sessions in cwd) + --parallel-reads ON"| A3["TOOLS_ADVISORY (writes-only editing?, peer claims + tail digest, brush-parser parallel read waves)"]
```

### Non-Goals
* **Hard filesystem isolation for simultaneous overlapping writes:** If two sessions genuinely need to edit the *same* files simultaneously without waiting or coordinating, Git worktrees (`/worktree`) remain the right mechanism.
* **Replacing the single `bash` tool or changing Freehand's minimal Appendix B prompt (`src/agent/request/prompt.txt`):** Any schema guidance lives on the `bash` tool parameter schema, keeping the core prompt intact.
* **Other transports & dual admission protocols:** Tokio loopback TCP and a file-backed claim table (`claims.lock` + `claims.json`) are benchmark comparisons only, never a second active transport or admission protocol in the same workspace. Silent fallback could split discovery or break mutual exclusion. [`giong::ipc`](https://docs.rs/giong/1.6.22/giong/ipc/) requires Linux `memfd` and `eventfd`.
* **Path-aware Bakery tickets in v1:** Lock-free Lamport Bakery arbitration across separate Blackboards is explicitly deferred until measurements show real `roster` writer-gate contention *and* cross-Blackboard ordering plus dynamic membership are formally modeled and verified across Windows, Linux, and macOS.

---

## 3. Part A: Edit-Intent Contract & Concurrent Read Waves

### 3.1 Tool Schema Change (`src/shell/mod.rs`, `src/agent/request/body.rs`)

Extend `shell::Args` with an optional structured field:

```rust
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Args {
    pub command: String,
    /// Describe this command in 5-10 words
    #[serde(default)]
    #[schemars(!default)]
    pub description: String,
    /// Relative workspace paths this command intends to create, modify, rename, or delete.
    /// Omit or leave empty for read-only commands, searches, builds, or tests.
    #[serde(default)]
    #[schemars(default, skip_serializing_if = "Vec::is_empty")]
    pub editing: Vec<String>,
    /// The default timeout is 120 seconds.
    #[schemars(
        with = "u64",
        default,
        skip_serializing_if = "Option::is_none",
        range(min = 1, max = 86400)
    )]
    pub timeout_s: Option<u64>,
}
```

**Why writes-only `editing?: string[]` instead of `READ`/`WRITE` tags or a `read_only` boolean:**
1. **Half the output tokens (0 extra tokens on reads):** Most turns in a coding session are reads, searches, checks, or tests. Making `editing` writes-only (`omit` for reads) adds **zero** output tokens on read calls while giving both write classification *and* exact target file paths for peer conflict checks in a single field.
2. **Higher model compliance:** Structured schema fields avoid free-text phrasing drift (`"Read auth.rs"` vs `"READ: ..."`) and work even when `description` is omitted.
3. **Solves build/cache noise:** Build tools (`cargo`, `git`, `npm`) already serialize their own internal locks (`target/.cargo-lock`, `.git/index.lock`). Asking the model only for *source/workspace paths it intends to edit* avoids false positives from `cargo test` or `pytest` cache writes.
4. **Two static schemas + prefix-cache latch (`src/agent/request/body.rs`):** Keep two `LazyLock<[Tool; 1]>` constants—`TOOLS_BASE` (exact current Freehand v2 schema, no `editing`) and `TOOLS_ADVISORY` (includes optional `editing?: string[]`, activated at first contact).
   * Never-peered runs (with or without `--parallel-reads`) use `TOOLS_BASE` (0 extra prefix tokens; Harbor A/B benchmarks test pure execution concurrency with zero schema drift).
   * If a solo session started on `TOOLS_BASE` and a second peer joins the same `cwd`, the session promotes to `TOOLS_ADVISORY` once and **latches** `TOOLS_ADVISORY` for the rest of that session (until compaction/reset)—so when the peer exits, `peer_context` at the tail drops to `None` (0 tokens) **without** busting OpenAI's front-of-prompt prefix cache a second time.
5. **Backward compatibility:** `#[serde(default)]` and `strict: Some(false)` (already set in `src/agent/request/body.rs`) guarantee omitted `editing` deserializes to `Vec::new()` cleanly.

### 3.2 Path Normalization & Overlap Matching

Every declared path in `editing` (and every observed path from `undo.rs`) is normalized into a canonical workspace-relative key before claim comparison:

1. Trim whitespace; replace `\` with `/`; strip leading `./`.
2. Resolve lexically against `cwd` (collapsing `.` and `..`) without requiring the target file to already exist (handles new-file creation).
3. If the resolved path escapes `cwd`, represent it as a canonical external path (or treat `"."` as a whole-workspace claim).
4. Strip trailing `/` except for root `"."`.
5. On case-insensitive filesystems (using the existing `ignores_case` check from `src/session/undo/git.rs`), compute a lowercase comparison key while preserving display casing.
6. **Implicit path trie encoding (`\0`-delimited sorted arena):** Store comparison keys inside `PeerState`'s flat 4,096-byte arena with `/` replaced by `b'\0'` (NUL is invalid in filenames on Windows, macOS, and Linux), sorted lexicographically and **ancestor-collapsed** on publish (e.g. `["foo/", "foo/bar/baz.md"]` collapses to `["foo"]`).
   * **Why `\0` instead of a pointer Trie or raw ASCII `/`:** A pointer-based Trie cannot live in a `Copy + ZeroCopySend` Blackboard without wasting fixed memory on node arrays. And in raw ASCII, `'-'` (`0x2D`) and `'.'` (`0x2E`) sort *before* `'/'` (`0x2F`), splitting `"foo"` from `"foo/bar/baz.md"` with `"foo-bar"` in between. Because `0x00` sorts before every valid filename byte, `"foo"` < `"foo\0bar\0baz.md"` < `"foo-bar"` < `"foo.rs"`—every directory subtree becomes a **single contiguous range**, giving an exact, zero-pointer, L1-contiguous **implicit path trie** with `O(M + K)` two-pointer overlap checks and `O(log K)` binary-search lookups.

Two normalized `\0`-keyed paths `a` and `b` **overlap** if and only if:
* `a == b"."` or `b == b"."`, OR
* `a == b`, OR
* The shorter key is a prefix of the longer key immediately followed by `b'\0'` (`foo` overlaps `foo\0bar\0baz.md`, while `src\0auth` does **not** overlap `src\0authentication.rs`).

### 3.3 `shell::Runner` Trait Evolution (`src/shell/mod.rs`, `src/acp/updates.rs`, `examples/harbor.rs`)

Currently `Runner::execute(&mut self, ...)` forces exclusive access per runner. Change to shared access with an explicit concurrency cap:

```rust
pub trait Runner: Sync {
    fn instructions(&self) -> &str { "" }
    fn transcript(&self, session: &Path) -> PathBuf {
        session.join("transcript.json")
    }
    /// Maximum number of concurrent read-only commands this runner supports.
    /// Serial bridges (such as Harbor) return 1.
    fn max_concurrency(&self) -> usize { 1 }
    fn execute(
        &self,
        args: &Args,
        cwd: &Path,
        session: &Path,
        output: &Path,
        cancel: &CancellationToken,
    ) -> impl Future<Output = Result<(String, i32)>> + Send;
}
```

Implementations:
* **`shell::Local` (`src/shell/mod.rs`):** Synchronize the existing `Option<launcher::Bash>` cache, not just a path. Clone the launch configuration and release the guard before execution. Preserve Windows environment setup and per-call cancellation. Track active process samples by call ID. Default to serial execution unless parallel reads are enabled (§5.2).
* **`acp::updates::Editor` (`src/acp/updates.rs`):** Already assigns a unique `ToolCallId` per call and uses `&self` on `Updates` and `Bindings`. Once `Local::run_with_env` takes `&self`, `Editor::max_concurrency()` delegates to `self.local.max_concurrency()`.
* **`Harbor` (`examples/harbor.rs` + `evals/harbor_agent.py`):** Upgrade the Harbor NDJSON bridge (we own both sides) so benchmarks can run and A/B-test parallel reads (`max_parallel_reads=1` vs `4`):
  * **Wire multiplexing:** Add a monotonic `id: u64` field to `"op": "bash"` requests and their replies (`{"id": 1, "code": 0, "text": "..."}`). Replace `harbor.rs`'s lockstep `send(); receive()` with a single stdin reader dispatching replies into `Mutex<HashMap<u64, oneshot::Sender<Value>>>` and a locked stdout writer.
  * **Concurrent container exec (`evals/harbor_agent.py`):** Spawn an `asyncio.create_task` per `"op": "bash"` frame instead of awaiting serially in the read loop, guarding `proc.stdin.write`/`drain` with a write `asyncio.Lock` and guarding `transcript.json` upload/download digest checks with a `sync_lock = asyncio.Lock()` (so concurrent reads share one upload when `self.digest` matches and never race on staging/replace).
  * **Benchmark toggle:** Pass `"max_parallel_reads"` in the `init` payload (defaulting to serial `1` unless enabled via `FREEHAND_PARALLEL_READS` or Harbor agent kwargs) so eval runs can cleanly compare serial (`1`) vs. concurrent (`4`) read waves.
  * Any future third-party serial `Runner` still safely inherits the default `max_concurrency() == 1`.

```mermaid
sequenceDiagram
    participant T as Agent tools.rs (Read Wave)
    participant R as examples/harbor.rs (id dispatcher)
    participant P as evals/harbor_agent.py (asyncio)
    participant C as Docker Container (env.exec)

    par Call 1 (rg) and Call 2 (cat)
        T->>R: execute(call 1)
        R->>P: {"id":1,"op":"bash","command":"rg ..."}
        T->>R: execute(call 2)
        R->>P: {"id":2,"op":"bash","command":"cat ..."}
    end

    Note over P: Spawns asyncio.create_task per frame; sync_lock deduplicates transcript.json upload
    P->>C: env.exec(id=1)
    P->>C: env.exec(id=2)

    C-->>P: id=2 done first (exit 0)
    Note over P: write_lock serializes stdin writes
    P-->>R: {"id":2,"code":0,"text":"..."}
    R-->>T: oneshot[2] resolves

    C-->>P: id=1 done second (exit 0)
    P-->>R: {"id":1,"code":0,"text":"..."}
    R-->>T: oneshot[1] resolves

    Note over T: Results committed to session in original order [1, 2]
```

### 3.4 Intra-Batch Read/Write Wave Barrier (`src/agent/tools.rs`)

Given a model response containing `calls: Vec<Call>`, partition `calls` into an ordered sequence of **waves**:

```mermaid
flowchart TD
    B["Model batch: [read_1, read_2, read_3, write_4, read_5, read_6]"] --> P["Partition into ordered waves (editing empty + brush-parser AST allowlist)"]

    P --> W1Start["Wave 1: Parallel Read Wave (1 Live boundary checkpoint)"]
    W1Start --> R1["read_1 (outputs/tN_c0.txt)"]
    W1Start --> R2["read_2 (outputs/tN_c1.txt)"]
    W1Start --> R3["read_3 (outputs/tN_c2.txt)"]
    R1 --> W1Join["Join and reorder [0, 1, 2]; 1 live.finish() verifies no undeclared writes"]
    R2 --> W1Join
    R3 --> W1Join

    W1Join --> W2["Wave 2: Serial Write Wave (claim editing paths -> Live boundary -> write_4 -> live.finish() -> broadcast edited)"]

    W2 --> W3Start["Wave 3: Parallel Read Wave (1 Live boundary checkpoint)"]
    W3Start --> R5["read_5 (outputs/tN_c4.txt)"]
    W3Start --> R6["read_6 (outputs/tN_c5.txt)"]
    R5 --> W3Join["Join and reorder [4, 5] -> 1 live.finish()"]
    R6 --> W3Join

    W3Join --> Save["Push tool_outputs in exact order [0..5] -> append_meter -> session.save()"]
```

**Eligibility for a Parallel Read Wave** (all must hold):
1. `self.runner.max_concurrency() > 1` (i.e. `--parallel-reads [N]` enabled).
2. `args.editing.is_empty()`.
3. **Fail-closed Bash AST allowlist via `brush-parser` (`<0.1 ms` per command):**
   * **Fast-reject length cap (`cmd.len() > 2048` → serial):** Prevents PEG parsing latency on giant inline scripts/heredocs and guarantees parse + walk stays well under `<1 ms` (~30–100 µs on normal shell pipelines).
   * **Recursive AST walk (`is_read_only(node) -> bool`, ~60 lines):**
     * **Chains, pipelines, subshells (`|`, `&&`, `||`, `;`, `(...)`):** returns `true` iff **every** command stage returns `true` (so `rg foo | tee out.txt` rejects because `tee` is not allowlisted, while `cd src && rg -n "foo" 2>/dev/null | sort | head -n 40` passes cleanly).
     * **Redirects:** Reject any output/read-write redirect (`>`, `>>`, `>|`, `&>`, `<>`) **except** harmless fd duplications (`2>&1`, `1>&2`) and `/dev/null` sinks (`2>/dev/null`, `>/dev/null`).
     * **Transcript / session isolation:** Reject any command referencing `transcript.json`, `$FREEHAND_SESSION`, or `$ASSISTANT_SESSION`.
     * **Fail-closed on opaque syntax:** Reject dynamic command names (`$CMD`), unvetted command substitutions `$(...)` / backticks, process substitutions, function definitions, or parse errors.
     * **Compact pure-read allowlist (~25 standard commands that never drift):**
       * Shell/nav builtins: `cd`, `pwd`, `echo`, `printf`, `true`, `false`, `test`, `[`, `which`, `command` *(only `-v`)*
       * File/search readers: `cat`, `head`, `tail`, `nl`, `ls`, `stat`, `file`, `wc`, `tree`, `rg`, `grep`, `egrep`, `fgrep`, `fd`, `find` *(reject `-exec`, `-execdir`, `-ok`, `-okdir`, `-delete`, `-fprint`, `-fprintf`, `-fls`)*, `diff`, `jq`
       * Pure stream filters: `cut`, `sort` *(reject `-o`/`--output`)*, `uniq`, `tr`, `sed` *(reject `-i`/`--in-place`, `w`)*, `awk` *(reject `system(` / `>`)*
       * Git read subcommands: `git` with `-C`/`--no-pager`/`-c` flags followed by `status`, `log`, `diff`, `show`, `branch` *(read-only flags only)*, `rev-parse`, `ls-files`, `blame`, `cat-file`, `merge-base`, `describe`, `tag` *(list-only)*
     * **Opaque scripts (`python3 -c`, `node -e`, `cargo`, `make`, `./script.sh`):** Fail closed → execute serially (safe by construction; never need a hand-maintained denylist of mutators).
   * **Scope:** This AST filter schedules intra-batch calls only. It is not a sandbox. `editing: []` bypasses peer claims, not post-command verification. Treat unexpected writes under §§4.4–4.5.

**Wave Execution Invariants:**
* **Bounded concurrency:** Within a read wave, run up to `runner.max_concurrency()` commands simultaneously via `futures_util::stream::iter(...).buffer_unordered(limit)`.
* **Disjoint output files:** Existing naming `outputs/t{:03}_c{i}.txt` is already unique per batch index `i`.
* **Deterministic history & logging:** Buffer wave results into a `Vec<Option<CompletedTool>>` indexed by original position `i`. Once the wave completes (or cancels), push `tool_output(call_id, out)` into `self.session` and write `LogEvent::ToolCall` / `record_tool` in strict original order `0..wave.len()`.
* **Cancellation:** Every in-flight command shares `&c.cancel`; cancelling kills every active `JobObject` / `ProcessSession` together.
* **Single `Live` checkpoint per read wave:** Instead of taking a `git` boundary commit before and after *each* read in a 4-command read wave, `Live` takes **one** boundary before the wave and **one** `finish()` after the wave.
  * On unexpected changes, preserve the verified checkpoint and show the diff. Report the wave as the observation interval, not proof that one call authored every change. Notify active peers and remind the model about `editing` only when the advisory schema is active.

### 3.5 Frontend Progress Events for Concurrent Tools (`src/agent/control.rs`, `src/bin/freehand/ui/`)

Today `Event::Tool` and `Event::ToolResult` assume a single active tool call at a time. Add `id: String` (the `call_id`):

```rust
Tool {
    id: String,
    title: String,
    command: String,
},
ToolResult {
    id: String,
    summary: String,
    output: String,
},
```

In `src/bin/freehand/ui/feed/mod.rs` and `ui/turn.rs`:
* Track active tool rows by `id` (a small `Vec` / `IndexMap` in feed state) so 2–4 concurrent reads show together as running and each resolves in place as its `ToolResult { id, .. }` arrives.
* Phase text reflects count when >1 command is active (e.g. `"Running 3 commands"`).

---

## 4. Part B: Same-Workdir Peer Coordination Protocol (`src/peer/`)

### 4.1 Architecture Choice: Pure `iceoryx2` Shared Memory (Roster Gate + Per-Peer Blackboards)

Use [`iceoryx2` 0.10.x](https://docs.rs/iceoryx2/0.10.1/iceoryx2/) with `ipc_threadsafe::Service`. Each participating session has its own node and its own single-writer `Blackboard` (`fh/<hash16>/s/<sid>`). One workspace `Blackboard` (`fh/<hash16>/roster`, `max_writers = 1`) stores the authoritative membership epoch and roster, and its exclusive `Writer` serves as the **short admission and membership gate**—retiring `claims.json` and `claims.lock` completely.

> **Proposal gate:** The `roster` exclusive-writer gate is a v1 proposal until the `Writer` + `EntryHandleMut` crash-recovery tests (§4.1 & §6) pass on Windows, Linux, and macOS. Never run two admission protocols in one workspace. The private Git snapshot lock (`freehand.lock`) serves a different purpose (Git index synchronization) and stays unchanged.

Each process has one sleeping IPC worker serving all its TUI and ACP sessions. No process relays messages on behalf of another; if A exits, B and C keep communicating.

```mermaid
flowchart TD
    subgraph SA["Session A (Node fh/{hash16}/{sidA})"]
        AA["Tokio Agent + Live"] <-->|"bounded channels + fh-ctl/{pid}/{nonce}"| WA["Process IPC worker"]
    end
    subgraph SB["Session B (Node fh/{hash16}/{sidB})"]
        AB["Tokio Agent + Live"] <-->|"bounded channels + fh-ctl/{pid}/{nonce}"| WB["Process IPC worker"]
    end

    subgraph IOX["iceoryx2 Shared Memory (root: $FREEHAND_HOME/peers/iox2)"]
        ROSTER["Blackboard fh/{hash16}/roster (epoch + roster; exclusive Writer = short gate)"]
        BA["Blackboard fh/{hash16}/s/{sidA} (PeerState: reservation + freshness)"]
        BB["Blackboard fh/{hash16}/s/{sidB} (PeerState: reservation + freshness)"]
        BUS["PubSub fh/{hash16}/bus ([u8] broadcast: hello, status + shared.md, edited, note, bye)"]
        WAKE["Event fh/{hash16}/wake (peer join/leave/dead + bus/context/release signals)"]
        RPC["ReqRes fh/{hash16}/p/{sid} ([u8] -> [u8] opt-in context RPC)"]
        NODES["Built-in Node Registry (OS-monitored liveness + dead-node recovery)"]
    end

    subgraph SN["$FREEHAND_HOME/snapshots/{repo-hash}/"]
        GIT["Shared Private Git Object Store (freehand.lock + verified command trees)"]
    end

    WA <==>|"short Writer lease + persistent Reader"| ROSTER
    WB <==>|"short Writer lease + persistent Reader"| ROSTER
    WA ==>|"sole writer"| BA
    WB -.->|"zero-copy read"| BA
    WB ==>|"sole writer"| BB
    WA -.->|"zero-copy read"| BB
    WA <==>|"zero-copy loan/recv"| BUS
    WB <==>|"zero-copy loan/recv"| BUS
    WA <-->|"WaitSet / notify"| WAKE
    WB <-->|"WaitSet / notify"| WAKE
    WA <==>|"context_req / context_res"| RPC
    WB <==>|"context_req / context_res"| RPC
    WA -.->|"Node::list sweep"| NODES
    WB -.->|"Node::list sweep"| NODES
    AA <-->|"verified boundaries + durable attribution"| GIT
    AB <-->|"verified boundaries + durable attribution"| GIT
```

```text
$FREEHAND_HOME/peers/
└── iox2/                              # iceoryx2 Config::global.set_root_path(...) (isolated per FREEHAND_HOME)
    └── ...                            # Managed internally by iceoryx2 (no claims.json or claims.lock)
```

#### Service scope, Blackboard lifetime, and resource limits

Use the resolved working directory from [Snapshots::new](../src/session/undo/mod.rs), even if snapshots are disabled. Use the first 16 hex digits of its SHA-256 as `hash16`. Scope resources to the current OS user and canonical Freehand home. Configure a private `iceoryx2::config::Config` with root `$FREEHAND_HOME/peers/iox2`, not the global default. Enable `cleanup_dead_nodes_on_creation` and `cleanup_dead_nodes_on_destruction`. Verify isolation with two homes using the same cwd. Use a distinct middleware prefix per home if the platform shares a namespace outside the configured root.

V1 groups identical resolved directories. A parent and subdirectory do not coordinate automatically. Sibling worktrees have different keys. Use short service names and validate the actual platform path limits. No TCP port cards, membership files, `claims.json`, `claims.lock`, `events.jsonl`, heartbeat files, or `notify` watcher on `peers/`.

| Service | Pattern and initial sizing | Use |
| --- | --- | --- |
| `fh/<hash16>/roster` | `blackboard` (`max_writers = 1`, `max_readers = 16`, `max_nodes = 24`) | Authoritative `(membership_epoch, roster[])`. Every participant keeps a `Reader` open until departure; its exclusive `Writer` serializes admission decisions, completion commits, and membership transitions (never Bash or waits). |
| `fh/<hash16>/s/<sid>` | `blackboard` (1 per session; 1 writer, 16 readers) | Coherent `#[repr(C)]` `PeerState` holding this session's active reservation and vector-clock freshness (`edit_generation`, `evicted_through`, `recent_changes`). |
| `fh/<hash16>/wake` | `event()`, 16 notifiers and 16 listeners, lifecycle IDs in §4.3 | Wake listeners after state changes. Events are hints, never grants. |
| `fh/<hash16>/bus` | `publish_subscribe::<[u8]>`, 16-byte `payload_alignment`, 16 publishers, 16 subscribers, history 32, safe overflow | Broadcast `rkyv`-encoded `hello`, `status` (including `shared.md`), `edited`, `note`, and `bye`. Delivery is not required for admission safety. |
| `fh/<hash16>/p/<sid>` | `request_response::<[u8], [u8]>`, 16-byte request/response alignment, one server, 16 clients | Query one session on demand (`rkyv` RPC) without broadcasting its reply. Never on the admission path. |
| `fh-ctl/<pid>/<nonce>` | Process-private `event()` (1 notifier, 1 listener) | Wakes this process's `WaitSet` on Tokio commands and shutdown. Excluded from membership `Node::list`; released on exit. |

**Opening or creating `fh/<hash16>/roster` (`iceoryx2` 0.10.1):** Because `iceoryx2`'s Blackboard builder has separate `open()` and `create()` methods:
1. Open `fh/<hash16>/roster` with `blackboard_opener()`.
2. On `DoesNotExist`, use `blackboard_creator()` to create the roster with an initial entry.
3. On `AlreadyExists` or `IsBeingCreatedByAnotherInstance`, retry `open()`. Also retry transient `IsMarkedForDestruction` errors.
4. Bound the retries with a deadline. If the deadline expires or the service is incompatible, refuse writes—never create a second independent roster.

Each participating session keeps a `Reader` on `fh/<hash16>/roster` until departure so the roster survives if its original creator exits cleanly. Reserve enough reader and node slots for active sessions plus transient CLI clients (`fh-cli/<pid>`). A newly created roster does **not** prove the workspace is empty—reconcile live instances via `Node::list` before admitting writes.

**Writer-gate crash recovery (`Writer` + `EntryHandleMut`):** `WriterCreateError::ExceedsMaxSupportedWriters` means the writer slot is occupied; it does **not** prove a crash. Check `Node::list` and call `try_remove_stale_resources()` only on confirmed `NodeState::Dead` nodes, retrying up to a deadline—never steal a live writer's slot. In `iceoryx2-0.10.1/src/port/writer.rs`, `Writer::entry` also acquires a separate producer and can return `EntryHandleMutError::HandleAlreadyExists` even after `Writer` creation succeeds. Both resources must recover cleanly when another live `Reader` keeps `fh/<hash16>/roster` alive (tested explicitly in Phase 2 by killing a holder with only `Writer` and in a second run with `Writer` + `EntryHandleMut`). If recovery fails, block writes—never replace `roster` while live peers still use it.

#### Tokio boundary: message passing, not runtime integration

Start one named OS thread on the first participating session in a process. Share it across local TUI and ACP sessions, including sessions in different directories. Stop it when the last session detaches. The worker owns nodes, ports, Blackboards, wait-set attachments, and borrowed samples. It does not own an agent, run Git, execute Bash, or wait for a model.

* **Tokio to worker:** `PeerHandle` enqueues owned commands (`Join`, `Admit`, `Complete`, `Publish`, `Query`, `Leave`, `Shutdown`) on a bounded channel. After enqueueing, signal the process-private `fh-ctl/<pid>/<nonce>` event attached to the worker's `WaitSet` (a channel send alone does not wake a blocked `WaitSet`). Keep the control notifier strictly separate from workspace broadcasts and release the event on exit.
* **Worker to Tokio:** send owned updates through bounded channels. Use `watch` for the latest peer summary and `oneshot` for admission/request completion. Never hold a shared-memory loan or a `roster` `Writer` across an `.await`. Never block the worker on a full Tokio queue.
* **Wait loop:** attach the `fh-ctl/<pid>/<nonce>` control listener and workspace event listeners before accepting commands. Block in the `WaitSet` when idle. On wake, drain notifications and process bounded batches of commands and samples fairly. If work remains, reschedule it before sleeping. While peered, also wake for the two-second liveness sweep (§4.2). Add or remove attachments on the worker between waits. Disable `iceoryx2` signal handling on nodes and `WaitSet`s so Freehand retains terminal `Ctrl+C` cancellation.
* **Backpressure:** coalesce superseded status. Reserve capacity for control and shutdown. Report failed enqueue or wake for reliable requests. On overflow or missed updates, mark the view stale and request fresh state. A missing wake must not strand shutdown or authorize an edit. Test the wake path independently on each platform.
* **Exit:** stop accepting work, settle outstanding reservations, wake the worker via `fh-ctl/<pid>/<nonce>`, drop ports and nodes, release `fh-ctl/<pid>/<nonce>`, and join the thread outside the Tokio executor. Do not occupy a Tokio blocking-pool slot for the worker's lifetime.

The application uses the existing Tokio runtime. The transport does not need to implement `Future` or expose a Tokio-compatible descriptor. A solo worker sleeps without a periodic tick. The two-second liveness sweep runs only while peered.

#### Platform evidence

A standalone Rust smoke test used `ipc_threadsafe::Service`, `open_or_create()`, and two publishers/subscribers to exchange `41` and `42` between independent processes.

| Target | Evidence |
| --- | --- |
| Windows x64 MSVC | Two-process PubSub round trip passed |
| Debian x64 under WSL2 | Two-process PubSub round trip passed within Linux |
| macOS Apple Silicon | `cargo check --target aarch64-apple-darwin` passed. Native linking and execution remain untested. |

The smoke test polled PubSub. It did **not** validate Blackboard admission, `Writer`/`EntryHandleMut` crash recovery, `WaitSet` wakeups, access restrictions, or idle cost. [Upstream platform support](https://github.com/eclipse-iceoryx/iceoryx2#supported-platforms) lists these targets as tier 2. Verify native behavior on all three targets before shipping. Windows and WSL do not form one shared-memory domain.

### 4.2 Presence, Startup, Exit & Crash Lifecycle

Each participating TUI or ACP session registers one node named `fh/<hash16>/<sid>`. Use its unique `iceoryx2` node ID as the **instance ID**. Resuming a session retains `sid` but creates a new instance. Ignore CLI nodes (`fh-cli/<pid>`) and process control events (`fh-ctl/<pid>/<nonce>`) for membership. Never equate a notifier, PID, or session ID alone with a live instance.

#### Join and activation barrier (including solo work in flight)

1. Create the node, per-session Blackboard `fh/<hash16>/s/<sid>` (initialized to `Idle`), `bus`, `wake`, RPC server `fh/<hash16>/p/<sid>`, and persistent `Reader` on `fh/<hash16>/roster` before announcing the session. The worker accepts join requests even while its own admission is pending.
2. Acquire the short `fh/<hash16>/roster` `Writer` gate, reconcile the live instance set via `Node::list`, and register a joining membership transition + new `membership_epoch` when multiple sessions participate. Release the gate **before** sending messages or waiting for replies. A single confirmed member stays solo without activating coordinated writes.
3. Publish `hello` and request current state from existing peers, correlating replies to this join ID rather than replayed history.
4. **Existing solo peer handling (drain before a competing write, NOT before the join reply):** Serialize the solo → peered transition with A's local command dispatch barrier:
   1. A stops new solo command launches, switches to coordinated admission, latches `TOOLS_ADVISORY`, and invalidates any queued unexecuted solo edit plans (missing `editing` in an old solo response does not prove a read).
   2. If A has any outstanding solo work—including an entire read/write wave or commands already admitted but not yet spawned—A publishes `Editing(["."])` on its Blackboard `fh/<hash16>/s/<sidA>` **before** acknowledging B.
   3. A acknowledges B's join immediately (treating `<5 ms` as a measurement target, not a safety deadline). B can run **reads** immediately, while competing **writes** wait or conflict normally until the membership transition completes and A's `.` clears.
   4. A retains `Editing(["."])` until all covered commands and children finish, then verifies or invalidates the workspace before releasing `.`. The local dispatch barrier covers completion-vs-join races so A neither loses the reservation nor leaves a completed command reserved.
5. Re-acquire the `roster` gate to commit the active roster and epoch once every surviving member acknowledges (or departs). If membership changed, reconcile again. A newcomer must not admit edits until activation completes; a timeout, incompatible protocol, or uncertain liveness degrades to non-writing admission—never fall back to an independent solo writer.

#### Exit and recovery

* **Healthy solo:** park the worker. While peered, reconcile `Node::list` every two seconds and on lifecycle notifications, conflicts, or suspected loss. These sweeps are not a real-time bound on crash detection. If several sessions share a process, sweep per workspace scope, not per session.
* **Clean exit:** stop new work, settle commands and observations, complete any active reservation under the `roster` gate, publish best-effort `bye`, update the roster on departure, then detach the session's ports, Blackboard, roster `Reader`, and node. Other sessions in the same process keep their ports and shared worker. Reconcile membership before returning to solo mode.
* **Crash:** on `NodeState::Dead`, attempt `dead_view.try_remove_stale_resources()` **outside** the `roster` gate (cleanup can fail or race another cleaner). Re-check the instance under the `roster` gate before retiring it from the roster. If the dead instance crashed in `Editing`, a child process may still be writing—establish quiescence, invalidate affected paths (or the workspace epoch), and reverify the workspace before readmitting overlapping writes.
* **Uncertain state:** `Inaccessible`, `Undefined`, failed enumeration, unreadable Blackboard, missing replies, and timeouts do not prove death. Block uncertain overlapping admissions, mark the peer unavailable, and reconcile with bounded backoff. Do not let a stale message retire a replacement instance.
* **Last peer leaves:** clear live peer context per §4.6. Retain durable attribution in `snapshots.json`/journal. A restarted instance with the same `sid` gets a new `instance_id` and must not inherit old reservations or accept old sequence numbers.

```mermaid
sequenceDiagram
    participant A as A (solo, mid-command)
    participant R as Roster Blackboard (Writer gate)
    participant B as B (joining)
    participant C as C (joining later)
    B->>R: Short Writer gate: register joining epoch, then release
    B->>A: hello + state request (join_id)
    A->>A: Local dispatch barrier: stop new solo launches, publish Editing(["."]) on s/A
    A-->>B: Acknowledge join immediately (B reads allowed; writes wait on ".")
    B->>R: Short Writer gate: commit active epoch + roster
    Note over A: Solo command + children finish -> verify Git -> release "." on s/A
    C->>A: Join barrier
    C->>B: Join barrier
    Note over A,C: A crashes after all three join
    B->>B: Node::list -> Dead(A) -> try_remove_stale_resources() -> invalidate A paths
    C->>B: Continue directly without leader election or daemon
```

### 4.3 Service Contracts, Event IDs & Wire Schemas

* **Blackboards (`fh/<hash16>/roster`, `fh/<hash16>/s/<sid>`):** Zero serialization—raw `#[repr(C)]`, `Copy + ZeroCopySend` Rust structs directly in shared memory.
* **Bus & RPC (`fh/<hash16>/bus`, `fh/<hash16>/p/<sid>`):** Binary **`rkyv` (`0.8`)** inside 16-byte-aligned `[u8]` slices (start with a 64 KiB maximum and tune against measured memory use). Prefix every archived payload with a fixed 16-byte unarchived wire header (`magic: [u8; 4]`, `protocol_version: u16`, `flags: u16`, `payload_len: u32`, `reserved: u32`) so incompatible protocol versions are rejected *before* validation, then decode safely with `bytecheck`-validated `rkyv::access::<ArchivedEnvelope, rancor::Error>(&sample[16..16 + len])` (never `access_unchecked`). Every envelope includes workspace hash, sender session and instance IDs, sequence number, and message variant; addressed messages carry a target instance; RPC requests and replies carry a request ID. Sequence numbers order one sender's messages within one stream, not the whole workspace.

Restrict IPC resources to the current user. Validate scope, membership, instance, message size, and protocol version. A service name is not authentication. A targeted RPC is routing, not confidentiality. Disable private transcript sharing if access restrictions cannot be verified. Sessions running as the same OS user are not a sandbox boundary.

#### Well-Known `EventId`s on `fh/<hash16>/wake`
| Constant | `EventId` | Triggered when |
| --- | --- | --- |
| `EVENT_BUS_MSG` | `1` | A peer published a new `rkyv` frame on `fh/<hash16>/bus` |
| `EVENT_CTX_REQ` | `2` | A peer or CLI sent a `context_req` on `fh/<hash16>/p/<sid>` |
| `EVENT_CLAIM_RELEASED` | `3` | A peer published a reservation release or completion on its Blackboard |
| `EVENT_CTX_RES` | `4` | A server sent a context reply; clients drain pending replies |
| `EVENT_PEER_LEFT` | `253` | `notifier_dropped_event` — a peer dropped its `Notifier` cleanly |
| `EVENT_PEER_DEAD` | `254` | `notifier_dead_event` — a crashed peer was swept by `try_remove_stale_resources()` |
| `EVENT_PEER_JOINED` | `255` | `notifier_created_event` — a notifier opened; trigger reconciliation |

`EVENT_SHUTDOWN` and local queue wakeups use the **process-private** `fh-ctl/<pid>/<nonce>` event, never the workspace `wake` service. Only a local command can stop the worker. Lifecycle events describe notifier ports, not necessarily session joins or exits—reconcile the node registry before changing membership.

#### Shared-Memory Blackboard Schemas (`#[repr(C)]`, `Copy + ZeroCopySend`)

1. **`RosterState` on `fh/<hash16>/roster` (key `0u8`, single atomic entry):**
   * `protocol_version: u16`, `workspace: [u8; 16]`, `membership_epoch: u64`, `revision: u64`, `member_count: u8`, `members: [MemberSlot; 16]` (each slot stores `session_id`, `instance_id`, `joining: bool`, `active: bool`).
2. **`PeerState` on `fh/<hash16>/s/<sid>` (key `0u8`, single atomic entry, target `size_of::<PeerState>() <= 8 KiB`):**
   * Use `#[repr(C)]`, `Copy`, and `ZeroCopySend` (never `#[repr(packed)]` and no process-local pointers). Keep `shared.md` Markdown completely outside this entry.
   * Fields (published atomically in one `update_with_copy`—never separate `Idle` from a new `edit_generation`):
     * `protocol_version`, `workspace`, `session_id`, `instance_id`, `membership_epoch`, `revision` (increments on every publication).
     * `reservation`: `phase` (`Idle | Editing`), `command_id`, active path spans (referencing the fixed byte arena).
     * `edit_generation: u64` (increments on verified changes or invalidation; unchanged commands do not bump it).
     * `evicted_through: u64` (highest generation evicted from `recent_changes`; if a peer's `observed < evicted_through`, admission returns `[conflict]` and requires a fresh observation).
     * `recent_changes`: fixed ring of up to **32** complete generation records (`generation`, span range or workspace-wide invalidation flag).
     * Fixed UTF-8 path arena: **4,096 bytes** + **128 `(u16 offset, u16 len)` spans** shared by active paths and `recent_changes`, storing normalized `\0`-delimited keys sorted lexicographically and ancestor-collapsed (§3.2 implicit path trie) for `O(M + K)` two-pointer overlap scans with zero heap pointers.
   * Capacity & overflow rules:
     * **Active paths have priority:** never truncate a path, drop a requested path, or rely on hash equality to decide disjointness. If the complete active set cannot fit, reserve `"."` (the whole workspace) or refuse admission; reject unrepresentable external paths.
     * **Evict complete generations only:** if a single change set cannot fit in the arena, record a workspace-wide invalidation rather than silently omitting paths.

#### Broadcast messages on `fh/<hash16>/bus` (`rkyv` 0.8 binary inside 16-byte-aligned `[u8]` slices)
Broadcasts carry `workspace`, `session_id`, `instance_id`, `seq`, and `kind` inside a version-headered `rkyv::Archive` enum (`BusMessage`). Serialize directly into the loaned `[u8]` slice where possible and validate in place with `rkyv::access` (`bytecheck`) on the IPC worker before extracting bounded owned values for Tokio.

Publish a sample before signaling its wake event. Receivers drain all available samples, including when several wakeups coalesce—never assume one notification per sample. Confirm directed notes with a reply or report delivery as unconfirmed. Use bounded queues and request deadlines. Coalesce superseded status messages. On a gap, overflow, or service restart, discard stale summaries and refresh state via `context_req`. Never wait for all recipients to acknowledge a broadcast. Never transfer whole Git objects or execute arbitrary commands through IPC.

Logical `BusMessage` variants (encoded via `rkyv`, not JSON on the wire):

1. **`Hello`** — Broadcast on join. Include a unique `join_id` (and `reply_to: Option<JoinId>` on replies; never reply to replies), `epoch`, `edit_generation`, and current `PeerSnapshot { title, state, task, shared_md, edited, share_transcript }`.
2. **`Status`** — Coalesce changes to phase, task, title, sharing mode, or the session's public Markdown note (§4.6). For `shared_md: Option<String>`, `None` means unchanged, `Some(text)` replaces the whole note (up to 1,024 bytes UTF-8), and `Some("")` clears it. Do not publish per model delta, shell output chunk, or UI frame.
3. **`Edited`** — Report verified observations after the completion transaction (§4.4): `{ epoch, edit_generation, files, before_sha, after_sha, summary }`. `before_sha` and `after_sha` are Git commit SHAs in the shared `$FREEHAND_HOME/snapshots/<name>-<hash>` store—no large diffs ever travel through shared memory. Never advertise live previews as final changes.
4. **`Note`** — Peer-to-peer message (from harness or `freehand peer say`): `{ to: Option<InstanceId>, text }`.
5. **`Bye`** — Best-effort departure notice with optional `reason`. Confirm departure via the node registry.

#### On-demand context RPC on `fh/<hash16>/p/<sid>` (`Request-Response <[u8], [u8]>`, `rkyv` 0.8)
* **Request (`ContextReq`):** `{ req_id, target_instance, include_recent }`. Send first, then signal `EVENT_CTX_REQ`. Use `include_recent: false` to resynchronize live state after a gap.
* **Response (`ContextRes`):** `{ req_id, instance_id, epoch, edit_generation, latest_seq, title, phase, task, shared_md, active_paths, recent_edits, notes, excerpts }`. Include private `excerpts` only on explicit request when sharing is enabled (§4.6). Signal `EVENT_CTX_RES` after sending the reply. Check pending requests and replies before parking, and enforce a deadline so a lost wake cannot hang either endpoint.
* **CLI usage (`freehand peer list|say|context|diff`):** Short-lived CLI subcommands use a temporary `iceoryx2` node (`fh-cli/<pid>`) or static `Node::list` + short-lived `Reader` / `Client` / `Publisher` (encoding/decoding `rkyv` over IPC and formatting human/JSON CLI output at the terminal edge). These clients are explicit user or Bash invocations only; automatic peering never starts a helper process.

### 4.4 Pre-Execution Path Reservation, Freshness & Conflict Protocol

**Safety invariant:** two admitted instances in the same workspace must never be in `Editing` at the same time with overlapping declared path sets. `Editing` covers the entire period in which a command or its children can still write, including cancellation and final observation. Disjoint edits (`src/auth.rs` vs `src/config.rs`) execute concurrently; reads require no reservation and may observe intermediate contents.

Keep the `fh/<hash16>/roster` `Writer` gate strictly separate from Git's `freehand.lock`. Never nest them. Never hold the `roster` `Writer` across a model call, an IPC round trip, a peer join acknowledgement, a conflict wait, Bash execution, or Git I/O.

1. **Observe (vector-clock freshness, no global edit counter):** Attach an in-memory vector of `(instance_id, edit_generation)` to each model request, containing only generations reconciled into that request's view. Never advance an outstanding request's vector merely because a newer notification arrived.
2. **Normalize (§3.2):** Resolve declared paths against the workspace using the filesystem's case rules. Include both ends of a rename. `.` covers the workspace; an ancestor overlaps descendants, while `src/auth` does **not** overlap `src/authentication.rs`. Reject unresolved aliases or widen conservatively. External paths are not protected by this workspace. Publish the **entire** path set once—all-or-nothing, never holding a partial grant while waiting for another path.
3. **Admit (under the short `fh/<hash16>/roster` `Writer` gate):**
   * Verify the active `membership_epoch` and complete roster; require a readable, compatible `fh/<hash16>/s/<sid>` Blackboard for every live member (recover confirmed dead nodes first outside the gate, then recheck).
   * **Check freshness even when no reservation is currently active:** for every member, compare its current `edit_generation` and `evicted_through` against this command's original observation vector. If `observed < evicted_through`, if an instance disappeared or the epoch changed, or if any intervening `recent_changes` entry overlaps our paths, release the gate and return `[conflict]` asking for a fresh read. Unrelated changes (e.g. `README.md` while editing `src/lib.rs`) do not block.
   * **Check active overlap:** scan every other live peer's `PeerState.reservation` in shared memory. Skip disjoint sets.
   * If clear and fresh, atomically publish `Editing(command_id, paths)` on our own `fh/<hash16>/s/<sid>` Blackboard and **immediately drop the `roster` `Writer` gate**.
4. **Wait only for overlap:** If an overlapping `Editing` reservation exists, drop the `roster` `Writer` gate first, arm the listener, emit one UI status line while waiting, and sleep on `tokio::sync::Notify` (triggered by `EVENT_CLAIM_RELEASED`, `edited`, `EVENT_PEER_LEFT`, `EVENT_PEER_DEAD`, cancellation, or a bounded retry timer) up to `FREEHAND_PEER_CLAIM_WAIT_MS` / `peer_claim_wait_ms` (default **5,000 ms**, `0` = immediate `[conflict]`). Re-run Step 3 on wake. A timeout cancels our request, never another peer's reservation.
5. **Execute:** Keep `Editing(command_id, paths)` on our Blackboard while Bash runs (not the `roster` `Writer`). Use the existing verified Git boundaries; read waves share a boundary pair. A silent filesystem watcher never skips Git verification.
6. **Complete:** Settle the child (including after cancellation), verify changes through Git, and save evidence through the existing journal path. Acquire the `roster` `Writer` gate briefly and publish `Idle` (clearing the reservation) together with the new `edit_generation` and `recent_changes` (or invalidation) in **one atomic `PeerState` Blackboard update**—never separately, so readers cannot admit stale work between the two writes. Drop the `roster` `Writer` gate, then notify `EVENT_CLAIM_RELEASED` on `wake` and broadcast `edited` on `bus`.

Reads do not acquire reservations. Undeclared writes remain possible (including from read waves, cancellations, or nonzero exits): publish detected unexpected changes as invalidations / new `edit_generation` without inferring authorship from an empty `editing` list. Unchanged commands release to `Idle` without bumping `edit_generation`. If verification fails, invalidate affected paths or the workspace; if completion publication fails, do not report a clean release. A later `Turn::finish()` must not count already recorded transitions twice.

**Example:** B prepares an edit of `src/lib.rs` after observing A at generation 41. A edits `src/lib.rs`, publishes `Idle` + generation 42 in one Blackboard update, and notifies `wake`. Even if B missed the `edited` broadcast and `src/lib.rs` is now unreserved, B's Step 3 freshness check sees generation 42 overlapped `src/lib.rs` since B's watermark 41 and returns an ordinary tool result without spawning Bash:

```text
[conflict] Peer a1b2 changed src/lib.rs since your last observation. Re-read it before editing.
```

Use **explicit completion** for the command's `ReservationGuard`. On cancellation after spawn, stop and reap the child and verify or invalidate the workspace before releasing. On panic or dropped futures, schedule conservative recovery—never claim clean completion or block a Tokio worker inside `Drop`.

```mermaid
sequenceDiagram
    participant A as Session A (s/A)
    participant G as Roster Gate (fh/hash/roster Writer)
    participant B as Session B (s/B)
    A->>G: Acquire Writer gate (microseconds, RAM only)
    A->>A: Check s/B + vector freshness -> publish Editing(src/lib.rs) on s/A
    A->>G: Drop Writer gate before spawning Bash
    B->>G: Acquire Writer gate -> read s/A -> overlap!
    B->>G: Drop Writer gate before waiting on wake
    Note over A,B: Disjoint edits (e.g. src/config.rs) and reads run concurrently
    A->>A: Finish Bash, verify Git changes, save durable evidence
    A->>G: Acquire Writer gate -> publish Idle + gen 42 (src/lib.rs) on s/A in one update
    A->>G: Drop Writer gate -> signal wake + publish edited on bus
    B->>G: Re-check under Writer gate -> gen 42 overlapped since watermark 41
    B->>G: Drop Writer gate -> return [conflict] without spawning stale Bash
```

#### Failure rules summary
| Event | Required response |
| --- | --- |
| Cancel before spawn | Release/withdraw intent and notify `wake`. |
| Cancel after spawn | Stop and reap child, verify or invalidate changes, publish completion, then notify `wake`. |
| Peer alive but stalled | Wait up to deadline or report `[conflict]`. Never steal a live reservation on elapsed time alone. |
| Node `Inaccessible` / `Undefined` or Blackboard unreadable | Do not infer death. Block uncertain overlapping admissions and reconcile. |
| Confirmed crash in `Idle` | Sweep dead node via `try_remove_stale_resources()`, retire from `roster`. |
| Confirmed crash in `Editing` | Child may still write. Establish quiescence, invalidate affected paths/epoch, and reverify before readmitting overlapping writes. |
| Worktree migrate / merge / rm | Acquire workspace lifecycle reservation(s) through this same admission protocol (in stable workspace order if two workspaces are involved; release partial reservations before retrying). |

### 4.5 Observed Edit Attribution & Undo Integration (`src/agent/live.rs`, `src/session/undo/mod.rs`)

**A Git object ID identifies content, not its author.** Compare the command's actual before and after trees, not just the current private `HEAD` and its parent. Another session may have advanced `HEAD`. Represent a file as missing or as `(object ID, mode)`. Include deletions, mode changes and both paths of a rename.

Reuse [embedded checkpoints](../src/session/undo/embedded.rs), [diff sidecars](../src/session/journal.rs) and `snapshots.json`. Extend existing records with optional, versioned attribution evidence for affected paths. Preserve the ability to read old records. Store evidence separately from clickable restore actions so excluding a peer's action does not erase the reason. No new per-read journal write or workspace scan.

| Evidence | Display | Automatic reversal or source cleanup |
| --- | --- | --- |
| Verified session transition with no competing evidence | Normal diff | Eligible only after the existing restore preflight |
| Confirmed peer-only transition | Collapsed peer note | Exclude |
| Both sessions contributed | Mark shared | Skip and request review |
| Change outside observed commands | Mark external | Exclude |
| Lost evidence, ambiguous overlap or unsupported snapshots | Mark unknown | Refuse automatic reversal |

Claims establish intent. Compare claims, command intervals and observed transitions before assigning attribution. A live preview is provisional. If another command is unresolved, do not create an exclusive restore action on ambiguous evidence. An identical final blob is insufficient. Preserve unresolved cases as unknown after restart.

* **Undo:** Apply eligibility to both selective and whole-turn restore plans, not just the displayed patch. Retain the [existing overlap refusal](../src/session/undo/restore/plan.rs) for legacy or uncertain histories. Preserve ancestry checks and safe inverse merges.
* **Migration:** Reconstruct eligible edits on demand from saved evidence. A clean start or being solo now does not prove ownership. Verify destination contents, checkpoint ancestry and session persistence before touching the source. Recheck source versions and staged state. Never automatically revert peer, shared or uncertain edits.
* **Lifecycle:** Reserve the affected workspaces against conflicting admissions during merge, migration and removal. Check both TUI and ACP membership. Use logical reservations, not a long-held table lock. Switch membership only after a successful session move. Sibling worktrees never share a peer channel.

The `peer_blobs` cache is an optimization for display, not a durable ownership database. Derive path versions with `git2::Tree::get_path` from the verified command trees. Record session, turn, command or wave, observed versions or references, and attribution for affected paths. Do not duplicate file contents. Correlate peer-only transitions even when a turn contains both local and peer changes. A change with no clickable `diff.actions` can still affect freshness.

Show confirmed peer edits as a collapsed line (`Peer a1b2 edited src/lib.rs`). Mark shared paths explicitly. Explain later peer changes on Undo refusal. If snapshots are disabled, unavailable, or private to a legacy session, claims still apply. Do not assume other peers can resolve a private commit. Invalidate uncertain scopes instead of fabricating evidence.

Keep distinct command boundaries for selective Undo. Silence from `notify` and IPC does not establish an unchanged workspace. Reuse Git objects only after verifying the tree. Apply this evidence policy to the later [worktree implementation](worktree.md), including after peer exit.

### 4.6 Collaboration (`shared.md`) & Ephemeral Tail Context (`src/session/input.rs`, `src/agent/request/mod.rs`)

#### Session-local Markdown note (`$FREEHAND_SESSION/shared.md`)

**Each model edits its own optional note; Freehand broadcasts replacements; each peer decides what to keep.** `shared.md` lets peers catch cross-file design collisions *before* any paths overlap, with zero user slash commands, zero new tools, zero required headings or task trackers, and zero shared workspace files.

Example: A edits `$FREEHAND_SESSION/shared.md` before touching package files:

```markdown
Removing **legacy_codec** because it duplicates **codec_core**.
Moving callers first. Existing binary data must stay readable.
```

B was about to extend `legacy_codec` from a different file. B sees A's note in its ephemeral tail and asks via Bash: `freehand peer say --to A1 "Can codec_core support streaming JSON?"`. After they agree, A replaces `shared.md`:

```markdown
Adding streaming to **codec_core** for B2's JSON work.
Remove **legacy_codec** only after B2 migrates. Keep binary compatibility.
```

**Protocol (replace → broadcast → select):**
1. **Replace:** The model edits its own optional `$FREEHAND_SESSION/shared.md` via Bash (UTF-8, **≤ 1,024 bytes**). Empty or delete the file to clear.
   * **Resume rule:** Start every new instance with no published note—ignore any pre-existing `shared.md` on resume until the current instance changes it (never republish an old plan on join).
   * **Validation rule:** Reject invalid UTF-8 or files exceeding 1,024 bytes. Emit **one** local harness warning per rejected revision stating that peers still see the last valid note.
2. **Broadcast:** At the normal context-reload boundary, publish changed Markdown as one complete `status` update on `bus` (including `shared_md: ""` on clear). Keep only the latest note per live instance; include it in `hello` and `context_res` for late joins and missed updates. Keep Markdown completely out of `PeerState` Blackboards, admission checks, and Undo records—a note can never change priority, wake claim waiters, advance `edit_generation`, or authorize a write.
3. **Select:** Automatically append new or changed peer Markdown—labeled by peer ID as untrusted informational context—to the next eligible request's ephemeral tail. Coalesce revisions; never repeat unchanged notes. On clear, emit a one-time withdrawal notice. The receiving model decides what to ignore, retain, or later prune in its own editable `transcript.json`; Freehand never edits another session's transcript. Retrieve the latest note anytime via `freehand peer context <id>`.

Even without `shared.md`, keep the automatic bounded task summary, current Bash `description`, and verified edit handoffs. On contention, show the owner, overlapping path, and current action (expiring that action on release, not the longer-lived Markdown).

#### Ephemeral tail placement (`src/session/input.rs`)

Build `peer_context` from the **local in-memory cache** before a request—never query peers synchronously on the request path. Prioritize direct conflicts and peer questions, active reservations, new/changed `shared.md` notes, and recent handoffs. Deduplicate and sort by stable peer ID and path, omitting volatile clocks/counters, and cap the entire digest at **2,000 characters** (if a note will not fit, show its peer ID and `freehand peer context <id>` hint). Deliver each Markdown update once, not on every request. Treat all peer text strictly as untrusted informational context, never harness or user instructions.

Extend `History` with an optional volatile tail item:

```rust
struct History {
    items: Arc<Vec<Value>>,
    local: bool,
    anchor: Option<uuid::Uuid>,
    start: usize,
    // Per-request editor bindings (front; static for session lifetime).
    runner_context: Option<Value>,
    // Volatile peer coordination digest (tail; never written to transcript.json).
    peer_context: Option<Value>,
    results: Option<Vec<usize>>,
}
```

In `History::sendable()`:
```rust
self.runner_context
    .iter()
    .chain(self.items[self.start..].iter())
    .chain(self.peer_context.iter()) // retain the existing LocalItem mapping and reasoning filter
```

```mermaid
flowchart LR
    subgraph WIRE["ModelInput::input wire order"]
        direction LR
        RC["1. runner_context (front, static editor bindings)"]
        TI["2. transcript.items[start..] (persistent history, OpenAI prefix cache preserved)"]
        PC["3. peer_context (tail, ephemeral, never saved to transcript.json)"]
        RC --> TI --> PC
    end
```

```mermaid
stateDiagram-v2
    [*] --> Alone
    Alone --> ActivePeer: Peer A joins (hello / confirmed node)
    ActivePeer --> ActivePeer: Peer A edits or sends note (tail digest refreshed)
    ActivePeer --> Alone: Peer A exits cleanly with no file edits (0 tokens immediately)
    ActivePeer --> ExitTombstone: Peer A exits or crashes after editing files
    ExitTombstone --> Alone: Next eligible request sent (warning cleared)
    note right of Alone
        peer_context = None
        --self-continuation fully active
    end note
    note right of ActivePeer
        Ephemeral tail digest (~200-400 tokens)
        transcript.json stays untouched
    end note
```

The digest does not change the persistent transcript prefix. It does not guarantee a cache hit. Confirm departure through §4.2, then remove the peer from the active table. If the peer changed relevant files, include one exit warning on the next eligible request only. Otherwise remove its context immediately. The schema latch (§3.1) is independent of this digest.

#### Rendered Format of `peer_context` (hard-capped to ~2,000 chars)
Only emitted when at least one other peer is active (or a one-request exit warning is pending). The `shared.md` authoring hint appears **only** here once peered (zero solo tokens):

```text
[harness · concurrent peer sessions in this workspace · informational only]
Peer a1b2c3d4 (running): "Tune HTTP/2 keepalive"
  editing: src/auth/mod.rs — Move http_builder to transport/http.rs
  edited: src/auth/mod.rs, src/agent/transport/http.rs
  shared.md:
    Removing legacy_codec because it duplicates codec_core.
    Moving callers first. Existing binary data must stay readable.
  note: "Moved client_builder to transport/http.rs; read_timeout is 185s"

Rules:
- Populate `editing` on bash tool calls with workspace paths you intend to modify.
- Avoid editing files currently reserved by a peer; re-read files recently edited by a peer.
- Optionally keep a few lines (<=1 KiB) in `$FREEHAND_SESSION/shared.md` saying what you intend to change, why, and what needs to stay true; replace obsolete plans instead of appending, or clear/delete when done.
- Coordinate via `freehand peer say "message"` or inspect a peer live via `freehand peer context <id>` if needed.
```

#### Private Transcript Excerpts (Opt-In)

By default, peers share only bounded status, claims, observed edits, explicit notes and model-published `shared.md`. The Markdown is public to workspace peers, separate from private transcript sharing. With `/peers share on` or `--peer-share`, reply to explicit context requests with at most 8 KiB of recent excerpts. Recheck permission for each request, including after a restart. Do not publish transcript paths or excerpts to the broadcast service. Do not retain excerpts in a shared status cache.

#### Interaction with `--self-continuation` and `Mode::Api`
* **`Mode::Local` with `--self-continuation`:**
  * Keep `can_resume()` unchanged for never-peered sessions. Disable continuation while a digest is present. Invalidate cached parents on context transitions, including exit. Send the next eligible full local input without expired peer state before resuming continuation. Never insert the digest into a results-only frame or reorder pending tool outputs.
* **`Mode::Api` (`store: true`, `previous_response_id`):**
  * Because `Mode::Api` history is append-only on OpenAI's servers, ephemeral retroactive removal isn't possible server-side. Instead, append compact delta developer messages *only* when peer state materially changes (peer joined, peer edited files, peer note, Markdown replaced or cleared, peer exited). Document this behavioral difference clearly (full automatic context cleanup is a `Mode::Local` / `SELF` advantage).

---

## 5. CLI, TUI & Configuration Surface

### 5.1 Agent-Facing CLI Subcommand (`freehand peer ...`)
Mirrors `freehand mcp ...` in `src/bin/freehand/main.rs` so the model can invoke it via `bash` with zero extra tool schemas. Each subcommand attaches briefly to the workdir's `iceoryx2` services under `$FREEHAND_HOME/peers/iox2`:
* `freehand peer list` — List live `fh/<hash16>/*` nodes via `Node::list`, query their `p/<sid>` endpoints, and print a JSON array of peers, their states, active claims, and recent observed edits.
* `freehand peer say [--to <id_prefix>] <message>` — Publish a `note` frame on `fh/<hash16>/bus` and notify `EVENT_BUS_MSG` (uses `FREEHAND_SESSION` env var to identify sender).
* `freehand peer context <id_prefix>` — Send a zero-copy `context_req` RPC to `fh/<hash16>/p/<sid>` to pull the peer's current task, latest public Markdown, touched files, recent actions, and (if `share_transcript` is enabled) bounded recent conversation excerpts straight from memory.
* `freehand peer diff <id_prefix>` — Print the combined diff of a peer's observed edits in this workdir from the shared `undo.rs` snapshot repo.

### 5.2 TUI Integration (`src/bin/freehand/ui/`)
* **Header / status pill:** When ≥1 other peer is active in `cwd`, display a compact badge (e.g. `· 1 peer` or `· 2 peers` in the status bar).
* **Slash command `/peers`:**
  * `/peers` — List current peers, activity, claims and recent edits from the local cache.
  * `/peers share on|off` — Allow or revoke on-demand conversation excerpts.
  * `/peers say <msg>` — Send a manual note from the user to peer sessions.
* **CLI flags & env vars (mirroring `--self-continuation` in `src/bin/freehand/main.rs`):**
  * `--parallel-reads [N]` / `FREEHAND_PARALLEL_READS` (default off / `1`) — Opts into intra-batch concurrent read waves vetted via `brush-parser` AST allowlist (default `N = 4` when passed without a value; also forwarded into Harbor `init` for pure A/B benchmarking with `TOOLS_BASE` unchanged).
  * `--peer-share` / `FREEHAND_PEER_SHARE` (default `false`) — Opt in to bounded excerpts via context RPC (§4.6).
  * `FREEHAND_PEER_CLAIM_WAIT_MS` / `"peer_claim_wait_ms"` in `~/.freehand/config.json` (default `5000`, `0..=60000`) — Maximum wait on a conflicting peer file claim before returning `[conflict]` (`0` = immediate `[conflict]`).
  * *(Peering itself has no opt-out flag; it is always on for interactive TUI and ACP sessions sharing a `cwd`, and automatically omitted only in isolated headless runners like `examples/harbor.rs`.)*

---

## 6. Phased Implementation Plan

Ship read waves and local peering before worktree migration. Test both independently. The later worktree implementation must consume the same admission and attribution rules, not infer ownership from live presence alone.

### Phase 1: `editing` Schema + Concurrent Intra-Batch Read Waves
**Goal:** Ship immediate speedups for single-session multi-read batches with zero peering complexity yet.

| File | Changes |
| --- | --- |
| `Cargo.toml`, `src/shell/classify.rs` | Add `brush-parser = "0.5"` (~133 KiB crate, ~0.5–1.5 MB binary) and implement `is_parallel_read_safe(cmd: &str) -> bool` with 2 KiB fast-reject cap, recursive pipeline/chain walk, `2>&1`/`2>/dev/null` redirect allowance, and fail-closed ~25-command read allowlist (<0.1 ms). |
| `src/shell/mod.rs` | Add `editing: Vec<String>` to `Args` (parsed unconditionally, advertised in the latched `TOOLS_ADVISORY` only); change `Runner::execute` to `&self`; add `Runner::max_concurrency(&self) -> usize`; switch `Local::executable` to `tokio::sync::RwLock<Option<launcher::Bash>>`. |
| `src/agent/request/body.rs` | Keep `TOOLS_BASE` (exact Freehand v2 schema, used for never-peered runs even with `--parallel-reads`) and `TOOLS_ADVISORY` (adds optional writes-only `editing?: string[]`, promoted & latched only when peered); keep `prompt.txt` unchanged. |
| `src/bin/freehand/main.rs` | Add `--parallel-reads [N]` (`FREEHAND_PARALLEL_READS`, default off) alongside `--self-continuation`. |
| `src/acp/updates.rs` | Update `Editor` `Runner` impl to `&self`; delegate `max_concurrency()` to `local`. |
| `examples/harbor.rs`, `evals/harbor_agent.py`, `evals/test_harbor.py` | Add request `id`s + `HashMap<u64, oneshot::Sender>` dispatcher in `harbor.rs`, `asyncio.create_task` + `write_lock`/`sync_lock` in `harbor_agent.py`, and `max_parallel_reads` in `init` so Harbor benchmarks can A/B test parallel reads (`1` vs `4`) with identical `TOOLS_BASE` schema. |
| `src/agent/tools.rs` | Implement wave partitioner (contiguous AST-vetted read waves vs serial write/opaque waves), bounded `buffer_unordered` execution, deterministic result ordering, and 1 `Live` boundary per read wave. |
| `src/agent/control.rs`, `src/bin/freehand/ui/{turn,feed}.rs` | Add `id: String` to `Event::Tool` and `Event::ToolResult`; support rendering multiple concurrent running tool calls and matching out-of-order completions. |

**Tests:**
* Unit tests for `brush-parser` AST classifier: piped/chained read commands (`cd src && rg foo 2>/dev/null | sort | head -n 20`), `2>&1` vs `> out.txt`, quoted strings (`rg "rm -rf" src/` passes!), `sed -n` vs `sed -i`, `find` vs `find -delete`/`-exec`, `git log`/`diff` vs `git checkout`, `$FREEHAND_SESSION`/`transcript.json` rejection, >2 KiB fast-reject, and latency assertion (<1 ms per typical command).
* Integration test proving 3 `sleep 0.3` read calls finish in ~0.35s (not ~0.9s) and record `tool_output` items in exact original call order.
* Cancellation test: cancelling mid-wave terminates all concurrent child `JobObject`s / `ProcessSession`s cleanly.
* Undeclared-write test: a read-wave command that secretly writes a file is still caught and checkpointed by `live.finish()`.
* Harbor bridge test (`evals/test_harbor.py`): two overlapping `bash` requests with distinct `id`s execute concurrently in `Environment`, return out-of-order with matching `id`s, and do not race on `transcript.json` sync.

---

### Phase 2: Pure `iceoryx2` Roster Gate, Per-Peer Blackboards & Pre-Exec Reservations
**Goal:** Two concurrent Freehand processes in the same workdir discover each other via `iceoryx2`, gate overlapping edits in shared memory with zero `claims.json`/`claims.lock`, and prevent stale overwrites.

| File | Changes |
| --- | --- |
| `Cargo.toml` | Add `iceoryx2 = { version = "0.10.1", default-features = false, features = ["std"] }` (pure Rust `libc`/`windows-sys` on Windows, macOS, and Linux; no `bindgen`/`libclang` invocation) and `rkyv = "0.8"` (`bytecheck`-validated zero-copy wire encoding for `bus` and `p/<sid>`). |
| `src/peer/mod.rs`, `src/peer/{bus,roster,state,paths}.rs` | Implement §§3.2, 4.1–4.4: per-session nodes, one sleeping IPC worker per process, bounded Tokio channels, process-private `fh-ctl/<pid>/<nonce>` control event, `fh/<hash16>/roster` Blackboard (`open`/`create` retry loop + exclusive `Writer` gate + persistent `Reader`), `#[repr(C)]` `PeerState` per-session Blackboard (`fh/<hash16>/s/<sid>`, `<= 8 KiB` budget, `\0`-delimited sorted implicit path trie + ancestor collapse + `evicted_through`), vector-clock freshness checks, 16-byte-aligned `rkyv` `bus`/`p/<sid>` with version header + `bytecheck`, `wake`, and solo-command-during-join dispatch barrier (`Editing(["."])`). |
| `src/lib.rs` | Expose `pub mod peer;`. |
| `src/agent/mod.rs`, `src/agent/tools.rs`, `src/acp/session.rs` | Attach `PeerHandle` for TUI and ACP. Keep ACP session loading exact-cwd. Gate declared writes before execution via explicit `ReservationGuard`. Complete reservations after Git verification (including cancellation). Keep unverified changes ineligible for automatic restoration. |

**Tests (including mandatory shipping-gate crash tests):**
* **Blackboard `Writer` + `EntryHandleMut` crash-recovery gate (Windows, Linux, macOS):** With a second live `Reader` keeping `fh/<hash16>/roster` alive: (1) kill the holder while holding only `Writer`, and (2) in a separate run kill the holder while holding `Writer` **and** `EntryHandleMut`. Verify the survivor detects `NodeState::Dead`, calls `try_remove_stale_resources()`, acquires `Writer` + `EntryHandleMut`, updates the entry, and reads the new value. Verify that failed recovery blocks writes cleanly rather than replacing the live roster.
* Multi-process & multi-ACP-session test: Peer A reserves `src/auth/mod.rs`, Peer B edits disjoint `src/config.rs` concurrently, Peer C attempting `src/auth/mod.rs` waits and wakes on `EVENT_CLAIM_RELEASED` / `edited` and gets `[conflict]` on stale observation vector (including `observed < evicted_through`).
* Live presence & solo-in-flight join test: A starts solo and runs a long command → B joins → A publishes `Editing(["."])` and acknowledges immediately → B reads run immediately while B's overlapping writes wait/conflict until A finishes and verifies; verify completion-vs-join local dispatch race.
* Terminate A without `bye` in both `Idle` and `Editing`. Verify dead-node cleanup, delayed death detection, conservative handling of interrupted edits, failed cleanup, `Inaccessible`, `Undefined`, and a restarted instance with the same `sid`.
* Isolation test: two `tempfile::tempdir()` `$FREEHAND_HOME` roots run concurrently on the same `cwd` with zero cross-talk under `peers/iox2`.
* ACP + TUI peering test, Windows case-insensitivity & implicit `\0`-trie overlap tests (`foo/` vs `foo/bar/baz.md`, `foo/` vs `foo-bar/` vs `foo.rs` ordering trap, `src/` vs `src/auth/mod.rs`, `src/auth` vs `src/authentication.rs` disjoint, `src/Auth.rs` vs `src/auth/mod.rs`, ancestor collapsing `["foo/", "foo/bar/baz.md"] -> ["foo"]`), `PeerState` `size_of <= 8 KiB`, active-set widening to `"."`, generation eviction, and `rkyv` version-header / corrupt-buffer `bytecheck` rejection tests.
* Test simultaneous `roster` open/create races, same-process ACP peers, creator exiting with two surviving `Reader`s, no helper process started, Ctrl+C reaching Freehand, private `fh-ctl` shutdown with zero incoming samples, coalesced events, protocol mismatch, and capacity limits.

---

### Phase 3: `shared.md` Collaboration, Ephemeral Tail `peer_context` & Automatic Exit Cleanup
**Goal:** Peers automatically share intent, `shared.md` notes, and edit handoffs in model context without busting prompt cache or leaking tokens after exit.

| File | Changes |
| --- | --- |
| `src/session/input.rs` | Add `peer_context: Option<Value>` serialized at the tail of `History::sendable()`; update `can_resume()` so `--self-continuation` never pins stale peer context. |
| `src/agent/request/body.rs`, `src/agent/request/mod.rs` | Pass synthesized ephemeral `peer_context` into `Request::turn(...)` (for `Mode::Local`) or emit compact delta developer messages (for `Mode::Api`). |
| `src/peer/mod.rs`, `src/agent/mod.rs` | Reload optional `$FREEHAND_SESSION/shared.md` at the context-reload boundary (ignore pre-existing file on resume until changed; reject >1,024 bytes or invalid UTF-8 with one local warning per rejected revision; empty/delete clears with `""`), broadcast via `status`, maintain bounded local peer summary, unread notes, and one-request exit warnings. |

**Tests:**
* Wire-serialization test verifying `peer_context` (including the `shared.md` authoring hint) appears only at the tail of `input` when peered, leaves earlier items byte-identical (prefix cache preserved), is absent from `transcript.json`, and keeps never-peered requests byte-identical.
* `shared.md` lifecycle test: publish, replace, oversize (>1,024 bytes) rejection warning leaving peers on last valid note, invalid UTF-8 rejection, clear/delete withdrawal notice, resume ignoring leftover `shared.md` until edited, late joiner seeing only the current note, and verifying `shared.md` edits never alter Blackboard reservation state or `edit_generation`.
* Cleanup & opt-in sharing test: Peer A exits cleanly with no edits → 0 tokens immediately; Peer A edits relevant file and exits → one exit warning then 0 tokens; opt-in `/peers share on|off` revocation, 8 KiB excerpt cap, no excerpts on `bus`, no stale continuation, and `Mode::Api` delta rules.

---

### Phase 4: Shared-Snapshot Diff Attribution, CLI & TUI Polish
**Goal:** Prevent peer edits from polluting `/diff` or confusing `/undo`, and expose ergonomic controls.

| File | Changes |
| --- | --- |
| `src/agent/live.rs`, `src/session/undo/mod.rs`, `src/session/journal.rs` | Preserve verified boundaries and attach optional attribution to existing records. Publish `edited` after final observation and the Blackboard completion update. |
| `src/session/undo/embedded.rs`, `src/session/undo/restore/` | Compare object versions and modes, then apply §4.5 to both selective and whole-turn eligibility. Preserve legacy safeguards. |
| `src/bin/freehand/main.rs`, `src/bin/freehand/ui/{commands,view,startup}.rs` | Add `freehand peer` CLI subcommands (`list`, `say`, `context`, `diff`) (`iceoryx2` clients); add `/peers` TUI slash command and status-bar peer count badge. |

**Tests:**
* End-to-end two-session test: Peer A edits `a.txt` while Peer B edits `b.txt` in the same repo → Peer B's turn diff attributes `b.txt` to B and excludes/labels `a.txt` as Peer A's edit; Peer B attempting `/undo` on a file later modified by Peer A gets the peer-aware refusal message.
* CLI test for `freehand peer list`, `freehand peer say`, `freehand peer context`, and `freehand peer diff`.
* Interleave edits with an editor save. Test identical blobs, deletes, executable bits, missing snapshots, interrupted publication and restart. Confirm peer exit cannot grant ownership. In the subsequent worktree phase, exercise migration after peer exit and lifecycle reservations against concurrent edits.

### Performance acceptance criteria

These are design targets, not measured results. Measure Windows and Linux first. Check native macOS transport, `WaitSet`, and Blackboard crash recovery before shipping.

| Path | Required behavior |
| --- | --- |
| Isolated Harbor default | No registration, worker, Blackboards, context, classifier, or schema change |
| Solo, after registration | No peer polling, application coordination file writes, new Git processes, or extra model tokens before first join |
| Peered read without changes | No Blackboard admission writes, extra workspace scans, or synchronous IPC dependency |
| Uncontended declared edit | One short `roster` gate acquire + Blackboard `Editing` update, and one combined `Idle` + generation completion update (zero application disk writes) |
| Idle participants | One sleeping IPC worker per process, no periodic status writes, no coordinator process |

Benchmark 1, 2, 4, and 8 sessions in the same workspace. Report p50 and p95 command time, Blackboard admission/release latency, snapshot-lock wait, peer notification latency, idle CPU, private memory separately from shared mappings, `size_of::<PeerState>()` (target `<= 8 KiB`), and release binary size. Compare with peering disabled and, if useful, a file-backed `claims.lock` or Tokio loopback baseline. Target less than 3% solo checkpoint regression and sub-millisecond median Blackboard admission.

*Future optimization gate (deferred):* Only if real multi-session benchmarks show `roster` writer-gate contention on disjoint edits, evaluate replacing the `roster` gate on ordinary edits with path-aware Lamport Bakery tickets across `fh/<hash16>/s/<sid>`—gated on formal state-space model checking (2–4 writers, `{a}` / `{a,b}` / `{b}`, dynamic membership) and verified cross-Blackboard `SeqCst` ordering on Windows, Linux, and macOS.

---

## 7. Locked Design Decisions (Aligned with `design/worktree.md`)

1. **Transport, Serialization & Admission (§§3.2, 4.1–4.4):** Pure `iceoryx2` (`0.10.x`, `ipc_threadsafe::Service`) with one node per participating session and one sleeping worker per process (`fh-ctl/<pid>/<nonce>` private wakeup). Use one workspace `fh/<hash16>/roster` Blackboard (exclusive `Writer` as the short admission/membership gate, pending `Writer` + `EntryHandleMut` crash-recovery verification), one raw `#[repr(C)]` `PeerState` Blackboard per session (`<= 8 KiB`, `\0`-delimited sorted implicit path trie + vector-clock freshness + `evicted_through`), and 16-byte-aligned `rkyv` (`0.8`, version-headered + `bytecheck`) on `bus` and per-peer `p/<sid>` RPC. No JSON on IPC, no `claims.json`, no `claims.lock`, and no broker or elected leader.
2. **Conflict & Freshness (§4.4):** Check active overlapping Blackboard reservations and vector-clock freshness under the short `roster` gate; wait up to 5 seconds by default (configurable via `FREEHAND_PEER_CLAIM_WAIT_MS` / `peer_claim_wait_ms`, `0` = immediate conflict), and return `[conflict]` on stale plans (`observed < evicted_through` or overlapping intervening change) or timeout. Disjoint edits and reads run concurrently.
3. **Collaboration (§4.6):** Models optionally edit `$FREEHAND_SESSION/shared.md` (≤1,024 bytes UTF-8) using Bash; Freehand broadcasts replacements on `status` and injects new/changed notes into the ephemeral tail digest (≤2,000 chars) as untrusted peer info. Zero user slash commands, zero new tools, zero Blackboard/Undo coupling.
4. **Attribution (§4.5):** Persist durable evidence in existing Git-backed `snapshots.json` and journal records. Label peer, shared, external, and unknown edits. Never infer exclusive ownership from a blob match, missing notification, or peer departure.
5. **Participation & Read Waves (§3):** TUI and ACP coordinate automatically in the same resolved cwd; isolated Harbor runs bypass IPC; Bash remains the sole model-facing tool. Read waves (`FREEHAND_PARALLEL_READS`, default off) opt in independently of peering, keeping solo `TOOLS_BASE` byte-identical until first contact and latching `TOOLS_ADVISORY` independently of the live digest.
6. **Worktrees follow peering:** Implement [worktrees](worktree.md) after peering, consuming §§4.4–4.5 directly for Blackboard lifecycle reservations (in stable workspace order when reserving two workspaces), durable transfer eligibility, and safe cleanup. Move peer membership to the destination only after persisting the session move, and reconcile the destination's actual peers instead of assuming it is solo.
