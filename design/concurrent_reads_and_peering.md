# Spec & Implementation Plan: Concurrent Reads & Same-Workdir Session Peering

## 1. Overview & Motivation

Today, every Freehand session runs `bash` tool calls strictly sequentially (`src/agent/tools.rs`) even though `parallel_tool_calls: Some(true)` is enabled (`src/agent/request/body.rs`), and two Freehand sessions started in the same working directory have no awareness of each other:

1. **Unnecessary serialization of reads:** When the model batches several independent read/search commands (`rg`, `cat`, `git log`, `ls`), each waits for the previous command and its surrounding `undo.rs` Git checkpoint before starting.
2. **Blind collisions across same-folder sessions:** Two concurrent sessions in one workspace cannot see each other's active edits or intent. They can silently overwrite each other's changes, misattribute a peer's edits into their own `/diff` and inline previews, and leave stale context behind once a peer exits.

This document specifies a two-part, cleanly layered design built on primitives `freehand_rust` already has (`serde_json`, `notify`, `storage::try_lock`, `session::undo`'s shared per-worktree Git snapshot store, and `session::input::ModelInput`):

* **Part A — AST-Vetted Concurrent Read Waves (`brush-parser`):** Partition `parallel_tool_calls` batches into parallel read waves and serial write waves using `brush-parser` + a compact fail-closed read-command allowlist (<0.1 ms per command, zero solo schema/prompt changes, pure Harbor A/B benchmarking) while collapsing `Live` checkpoints to one per read wave.
* **Part B — Same-Workdir Peer Coordination Protocol:** A zero-daemon local coordination bus under `$FREEHAND_HOME/peers/<cwd-hash>/` supporting presence, writes-only edit advisory (`editing?: string[]`), pre-execution conflict gating, shared-snapshot diff attribution (`git2`), peer notes, optional on-demand transcript sharing, and **ephemeral tail-injected peer context that cleans itself up automatically on peer exit**.

---

## 2. Goals & Non-Goals

### Goals
* **Zero meaningful overhead when alone (Freehand v2 paper fidelity):** When running solo — **even with `--parallel-reads` enabled** — the `bash` tool schema stays byte-identical to Freehand v2 (`TOOLS_BASE`, no `editing` field), `peer_context` is `None` (0 extra LLM tokens), `--self-continuation` behaves identically to today, and the peer bus holds only a single `members/<id>.lock` plus one idle OS watcher on `members/` (0% CPU, 0 `claims.lock` or `events.jsonl` writes until a second peer joins).
* **Always-on automatic peering (no opt-out):** Opening a second Freehand session in the same `cwd` unconditionally activates peer coordination, writes-only edit advisory (`editing?: string[]`), conflict gating, and shared-snapshot diff attribution—leaving one session blind while another edits the same folder is unsafe for both. *(Only isolated container runners like `examples/harbor.rs` bypass the peer bus automatically; if filesystem locking fails, the session logs a warning and degrades gracefully.)*
* **Safe concurrency for reads:** Commands with no declared file edits run concurrently across peers without blocking; opting in with `--parallel-reads [N]` also runs contiguous AST-vetted read waves concurrently within a single session's batch (including clean Harbor A/B benchmarks with identical prompt & tool schema).
* **Prevent blind overwrites on the same source file:** Check active peer claims *before* spawning a mutating `bash` call, without ever placing OS-level file locks on repository source files (which break Windows tools, editors, `git`, and Unix atomic renames).
* **Ground-truth verification:** Treat model-declared `editing` paths as an **intent hint**, never sole proof of non-mutation. Post-command `undo.rs` / `notify` observation remains authoritative for diffs, undo checkpoints, and peer broadcasts.
* **Prefix-cache-friendly ephemeral context + automatic cleanup:** Inject peer state at the *tail* of `ModelInput` rather than the static system prompt or `transcript.json`. When a peer exits (or crashes), its coordination context disappears automatically on the next turn.
* **Cross-platform parity:** Must work cleanly on Windows (case-insensitive paths, mandatory lock semantics, `JobObject`) and Unix (`setsid`, POSIX locks, case-sensitive paths).

### Activation Matrix (Automatic Peering + `--parallel-reads`)

| Runtime state | `--parallel-reads` | Tool schema & peer advisory (`editing?: string[]`) | Local intra-batch concurrent reads (`brush-parser` AST) | Cross-peer concurrent reads |
| --- | --- | --- | --- | --- |
| **Solo** (1 session in `cwd`) | **Off** *(default)* | **`TOOLS_BASE`** (0 extra tokens) | **Off** (serial) | N/A |
| **Solo** (1 session in `cwd`) | **On** (`N > 1`) | **`TOOLS_BASE`** (0 extra tokens; pure Harbor A/B!) | **On** (up to `N` AST-vetted reads) | N/A |
| **Peered** (2+ sessions in `cwd`) | **Off** *(default)* | **`TOOLS_ADVISORY`** (always on via peer bus) | **Off** (serial within each session) | **On** (reads never block peers) |
| **Peered** (2+ sessions in `cwd`) | **On** (`N > 1`) | **`TOOLS_ADVISORY`** (always on via peer bus) | **On** (up to `N` AST-vetted reads) | **On** |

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
* **Heavy IPC stacks or background daemons:** No Arrow IPC (wrong fit for small, infrequent heterogeneous JSON events), no A2A HTTP server, and no long-lived daemon process to manage or crash-recover.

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
4. **Two static schemas + prefix-cache latch (`src/agent/request/body.rs`):** Keep two `LazyLock<[Tool; 1]>` constants—`TOOLS_BASE` (exact current Freehand v2 schema, no `editing`) and `TOOLS_ADVISORY` (includes optional `editing?: string[]`, advertised **only** when peered).
   * All solo runs (with or without `--parallel-reads`) use `TOOLS_BASE` (0 extra prefix tokens; Harbor A/B benchmarks test pure execution concurrency with zero schema drift).
   * If a solo session started on `TOOLS_BASE` and a second peer joins the same `cwd`, the session promotes to `TOOLS_ADVISORY` once and **latches** `TOOLS_ADVISORY` for the rest of that session (until compaction/reset)—so when the peer exits, `peer_context` at the tail drops to `None` (0 tokens) **without** busting OpenAI's front-of-prompt prefix cache a second time.
5. **Backward compatibility:** `#[serde(default)]` and `strict: Some(false)` (already set in `src/agent/request/body.rs`) guarantee omitted `editing` deserializes to `Vec::new()` cleanly.

### 3.2 Path Normalization & Overlap Matching

Every declared path in `editing` (and every observed path from `undo.rs`) is normalized into a canonical workspace-relative key before claim comparison:

1. Trim whitespace; replace `\` with `/`; strip leading `./`.
2. Resolve lexically against `cwd` (collapsing `.` and `..`) without requiring the target file to already exist (handles new-file creation).
3. If the resolved path escapes `cwd`, represent it as a canonical external path (or treat `"."` as a whole-workspace claim).
4. Strip trailing `/` except for root `"."`.
5. On case-insensitive filesystems (using the existing `ignores_case` check from `src/session/undo/git.rs`), compute a lowercase comparison key while preserving display casing.

Two normalized paths `a` and `b` **overlap** if and only if:
* `a == b`, OR
* `a == "."` or `b == "."`, OR
* One is a directory prefix of the other (`a.starts_with(format!("{b}/"))` or vice versa).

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
* **`shell::Local` (`src/shell/mod.rs`):** Change `executable: Option<PathBuf>` to `executable: tokio::sync::RwLock<Option<PathBuf>>`. Return `max_concurrency()` = `4` (overridable via `FREEHAND_MAX_PARALLEL_READS`, clamped to `1..=16`).
* **`acp::updates::Editor` (`src/acp/updates.rs`):** Already assigns a unique `ToolCallId` per call and uses `&self` on `Updates` and `Bindings`. Once `Local::run_with_env` takes `&self`, `Editor::max_concurrency()` delegates to `self.local.max_concurrency()`.
* **`Harbor` (`examples/harbor.rs` + `evals/harbor_agent.py`):** Upgrade the Harbor NDJSON bridge (we own both sides) so benchmarks can run and A/B-test parallel reads (`max_parallel_reads=1` vs `4`):
  * **Wire multiplexing:** Add a monotonic `id: u64` field to `"op": "bash"` requests and their replies (`{"id": 1, "code": 0, "text": "..."}`). Replace `harbor.rs`'s lockstep `send(); receive()` with a single stdin reader dispatching replies into `Mutex<HashMap<u64, oneshot::Sender<Value>>>` and a locked stdout writer.
  * **Concurrent container exec (`evals/harbor_agent.py`):** Spawn an `asyncio.create_task` per `"op": "bash"` frame instead of awaiting serially in the read loop, guarding `proc.stdin.write`/`drain` with a write `asyncio.Lock` and guarding `transcript.json` upload/download digest checks with a `sync_lock = asyncio.Lock()` (so concurrent reads share one upload when `self.digest` matches and never race on staging/replace).
  * **Benchmark toggle:** Pass `"max_parallel_reads"` in the `init` payload (defaulting to `4`, configurable via `FREEHAND_MAX_PARALLEL_READS` or Harbor agent kwargs) so eval runs can cleanly compare serial (`1`) vs. concurrent (`4`) read waves.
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
   * *Note:* Cross-session peer concurrency does **not** run this intra-batch AST filter—any peer call with `editing: []` (including `cargo test` or `python3` reads) runs concurrently across peers, while intra-batch waves use the AST allowlist to guarantee zero intra-turn ordering races.

**Wave Execution Invariants:**
* **Bounded concurrency:** Within a read wave, run up to `runner.max_concurrency()` commands simultaneously via `futures_util::stream::iter(...).buffer_unordered(limit)`.
* **Disjoint output files:** Existing naming `outputs/t{:03}_c{i}.txt` is already unique per batch index `i`.
* **Deterministic history & logging:** Buffer wave results into a `Vec<Option<CompletedTool>>` indexed by original position `i`. Once the wave completes (or cancels), push `tool_output(call_id, out)` into `self.session` and write `LogEvent::ToolCall` / `record_tool` in strict original order `0..wave.len()`.
* **Cancellation:** Every in-flight command shares `&c.cancel`; cancelling kills every active `JobObject` / `ProcessSession` together.
* **Single `Live` checkpoint per read wave:** Instead of taking a `git` boundary commit before and after *each* read in a 4-command read wave, `Live` takes **one** boundary before the wave and **one** `finish()` after the wave.
  * If `live.finish()` detects unexpected workspace edits during a read wave (an undeclared write), it still saves the real checkpoint, renders the inline diff, broadcasts the observed edit to peers, and appends a harness note reminding the model to declare `editing` paths.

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

### 4.1 Architecture Choice: Local Filesystem Bus + OS Locks (V1)

All peers working in the same canonical `cwd` coordinate through a directory under `$FREEHAND_HOME`:

```mermaid
flowchart TD
    subgraph SA["Session A (PID 101, cwd=/repo)"]
        AA["Agent + Live + PeerHandle"]
    end
    subgraph SB["Session B (PID 202, cwd=/repo)"]
        AB["Agent + Live + PeerHandle"]
    end

    subgraph PB["$FREEHAND_HOME/peers/{repo-hash}/"]
        M["members/: a1b2.lock + a1b2.json, c3d4.lock + c3d4.json"]
        CL["claims.lock + claims.json (atomic advisory file claims)"]
        EV["events.jsonl (NDJSON log watched via notify)"]
    end

    subgraph SN["$FREEHAND_HOME/snapshots/{repo-hash}/"]
        GIT["Shared Private Git Object Store (before/after SHAs and blob OIDs)"]
    end

    AA <-->|"OS lock + presence"| M
    AB <-->|"OS lock + presence"| M
    AA <-->|"check + claim (write calls only)"| CL
    AB <-->|"check + claim (write calls only)"| CL
    AA <-->|"append / notify watch"| EV
    AB <-->|"append / notify watch"| EV
    AA <-->|"checkpoint + diff SHAs"| GIT
    AB <-->|"filter peer blobs + /undo check"| GIT
```

```text
$FREEHAND_HOME/peers/<name>-<sha256(resolved_cwd)[..16]>/
├── members/
│   ├── <session_id>.lock      # Exclusive OS lock held for session lifetime (auto-released on crash)
│   └── <session_id>.json      # Atomic presence snapshot (pid, task, state, transcript_path, share_mode)
├── claims.lock                # Short-lived exclusive OS lock for atomic check-and-claim
├── claims.json                # Active advisory file claims across all live peers
└── events.jsonl               # Append-only NDJSON event stream watched via `notify`
```

**Why this transport:**
* **Zero new dependencies:** Uses `serde_json`, `sha2`, `notify`, `tokio`, and `storage::{atomic, try_lock}` already in `Cargo.toml`.
* **Zero zombie state:** Every peer holds an open `File` lock on `members/<session_id>.lock` for its entire lifetime. Any peer can test liveness instantaneously with `try_lock` (and immediately unlock if acquired)—if a peer is `SIGKILL`ed or crashes, the OS releases its lock automatically on both Windows and Unix.
* **No central daemon or leader election complexity:** Any session can start/stop in any order.
* **Same workdir key as `undo.rs`:** Uses `undo::git::resolved(&cwd)` + SHA-256 prefix, guaranteeing exact alignment with `$FREEHAND_HOME/snapshots/<name>-<hash>/`.
* *(V2 escape hatch)* If sub-millisecond bidirectional RPC is ever needed, an authenticated loopback TCP broker (identical to `src/acp/servers.rs`) can be layered behind the same `PeerBus` trait without changing the protocol schema or `Agent` integration.

### 4.2 Data & Event Schemas

#### Member Presence (`members/<session_id>.json`)
```json
{
  "version": 1,
  "session_id": "a1b2c3d4-...",
  "pid": 48120,
  "title": "Tune HTTP/2 keepalive",
  "state": "running",
  "task": "Moving client_builder to transport/http.rs",
  "transcript_path": "C:/Users/zach/.freehand/sessions/a1b2c3d4-.../transcript.json",
  "share_transcript": false,
  "updated_at": 1797411200
}
```

#### Claim Table (`claims.json`)
```json
{
  "version": 1,
  "claims": [
    {
      "session_id": "a1b2c3d4-...",
      "claim_id": "7f9e...",
      "paths": ["src/auth/mod.rs", "src/agent/transport/http.rs"],
      "description": "Move http_builder to transport/http.rs",
      "acquired_at": 1797411205
    }
  ]
}
```

#### Event Log (`events.jsonl`, one JSON object per line)
All events share `{ "v": 1, "ts": <unix_secs>, "session_id": "<uuid>", "kind": ... }`:

1. **`hello`** — Session joined this workdir (`title`, `share_transcript`).
2. **`status`** — Session transitioned state (`idle | thinking | running`, optional short `task` summary derived from user prompt or current tool description).
3. **`edited`** — Observed filesystem changes emitted after `live.finish()` or turn completion:
   ```json
   {
     "v": 1, "ts": 1797411210, "session_id": "a1b2...", "kind": "edited",
     "files": ["src/auth/mod.rs", "src/agent/transport/http.rs"],
     "before": "9f3a...40hex",
     "after": "4c1b...40hex",
     "summary": "Edited 2 files · +15 -15"
   }
   ```
   `before` and `after` are Git commit SHAs in the **shared** `$FREEHAND_HOME/snapshots/<name>-<hash>` store—no large diffs ever travel over IPC.
4. **`note`** — Explicit peer-to-peer message (from harness or `freehand peer say`):
   ```json
   {
     "v": 1, "ts": 1797411212, "session_id": "a1b2...", "kind": "note",
     "to": null,
     "text": "Moved client_builder into src/agent/transport/http.rs; read_timeout is PROGRESS+5s"
   }
   ```
5. **`bye`** — Clean session exit (also synthesized locally whenever another peer detects a dropped `members/<id>.lock`).

**Log Compaction / Rotation:** When a session starts and detects it is the *only* live member in `members/` (all other `.lock` files are unlocked), it removes stale `members/*` files, clears stale `claims.json`, and truncates `events.jsonl` if > 256 KiB.

### 4.3 Pre-Execution Claim & Conflict Protocol

Before executing a `bash` call in `Agent::tool()`:

1. **Empty `args.editing` (read/search/test/build):**
   * Skip claim acquisition entirely. Execute immediately in parallel with any peers.
2. **Non-empty `args.editing` (declared edit intent):**
   * Normalize paths per §3.2.
   * Run atomic check-and-claim under `claims.lock`:
     1. Prune any existing claim whose owning `members/<sid>.lock` is not locked (crashed peer cleanup).
     2. Find any live peer claim overlapping `args.editing`.
     3. **No conflict:** Insert our claim, atomically write `claims.json`, drop `claims.lock`, and return an RAII `ClaimGuard` (whose `Drop` removes the claim even on panic or cancellation).
     4. **Conflict detected:**
        * Emit `Event::Line("Waiting for peer <short_id> editing <paths>…")` to the UI.
        * Wait up to `CLAIM_WAIT` (default **5,000 ms**, configurable via `FREEHAND_PEER_CLAIM_WAIT_MS` or `"peer_claim_wait_ms"` in `~/.freehand/config.json`, clamped to `0..=60000`; `0` returns `[conflict]` immediately; cancellable via `c.cancel`), waking on `notify` changes to `claims.json` (with a 250ms fallback poll).
        * **Case 1 — Peer releases claim cleanly *without* modifying any overlapping file:** Re-attempt claim and run normally.
        * **Case 2 — Peer finishes and *did* modify an overlapping file during our wait (or since our last turn started):** **Do NOT blindly run our stale edit.** Return a structured tool result directly to the model:
          ```text
          [conflict] Peer session a1b2 just modified src/auth/mod.rs while this command waited.
          Re-read the affected file(s) before applying your edit.
          ```
        * **Case 3 — Peer still holds the claim after `CLAIM_WAIT`:** Return:
          ```text
          [conflict] Peer session a1b2 is currently editing src/auth/mod.rs ("Moving http_builder").
          Coordinate via `freehand peer say`, work on another file, or retry shortly.
          ```

This eliminates the classic TOCTOU race when two models simultaneously generate edits to the same file during the same second, while keeping reads and disjoint edits 100% non-blocking.

```mermaid
sequenceDiagram
    participant A as Session A (a1b2)
    participant C as claims.json (claims.lock)
    participant E as events.jsonl (notify)
    participant B as Session B (c3d4)

    Note over A: Tool call: editing=["src/auth/mod.rs"]
    A->>C: Lock, prune dead locks, claim ["src/auth/mod.rs"]
    C-->>A: ClaimGuard acquired

    Note over B: Concurrent read: editing=[] ("rg timeout src/ui.rs")
    Note over B: Empty editing -> skips claims entirely, runs immediately!

    Note over B: Next tool call: editing=["src/auth/mod.rs"]
    B->>C: Check overlap for ["src/auth/mod.rs"]
    C-->>B: Conflict with live peer a1b2
    Note over B: UI shows "Waiting for peer a1b2..." (up to CLAIM_WAIT)

    Note over A: bash finishes + live.finish() commits snapshot
    A->>E: Append {"kind":"edited","files":["src/auth/mod.rs"],"before":S1,"after":S2}
    A->>C: Drop ClaimGuard (removes claim)

    E-->>B: notify wakes B (src/auth/mod.rs modified by a1b2)
    C-->>B: notify wakes B (claim released)
    Note over B: File changed during wait -> do NOT run stale edit!
    B-->>B: Return "[conflict] Peer a1b2 modified src/auth/mod.rs; re-read first" to model
```

### 4.4 Observed Edit Attribution & Undo Integration (`src/agent/live.rs`, `src/session/undo/mod.rs`)

Because `undo.rs` keys its private Git store by `resolved_cwd`, all concurrent sessions in the same folder share the same Git object database.

1. **Broadcasting observed edits:**
   * After `live.finish()` (or `Turn::finish()`), if `diff.actions` is non-empty, the session broadcasts an `edited` event containing `files`, `before` commit SHA, `after` commit SHA, and `summary`.
   * *Bonus optimization:* When `Live::during` starts command `k+1` after command `k` finished and no watcher event or peer `edited` event arrived in between, reuse command `k`'s `after` commit instead of running a redundant `Turn::boundary()` commit!
2. **Diff attribution & filtering in Peer B (via `git2` in `src/session/undo/embedded.rs`):**
   * Peer B tracks a map of peer-authored file states: `peer_blobs: HashMap<NormalizedPath, PeerEdit { session_id, before, after, blob_oid }>`.
   * When Peer B computes a live preview or end-of-turn diff (`Turn::command` / `Turn::finish`), classify each changed file `p` by comparing its blob OID in the `after` tree against `peer_blobs[p].blob_oid` in-process via `git2::Tree::get_path` (zero `git` subprocesses):
     * **Session-only:** Normal diff + undo checkpoint in Peer B.
     * **Peer-only** (`p`'s `after` blob matches Peer A's reported `after` blob and Peer B did not edit `p`): **exclude `p` from Peer B's undoable patch** and render a **1-line collapsed attribution note** (`Peer a1b2 edited src/auth/mod.rs`).
     * **Both-edited** (*both* Peer A and Peer B modified `p` during the same window): keep `p` visible in Peer B's diff with an explicit marker (`Modified by both this session and peer a1b2`) — and in `design/worktree.md`, peered `/worktree` uses this same check to refuse auto-reverting `p` in `main`.
3. **Safer `/undo` messaging (`src/session/undo/restore/mod.rs`):**
   * `restore.rs` already refuses to overwrite a file whose current contents no longer match the checkpoint's `after` blob. When that check fails, look up `peer_blobs`—if a peer owns the newer blob, surface `"Undo refused: src/auth/mod.rs was subsequently edited by peer a1b2"` instead of a generic external-change message.

### 4.5 Ephemeral Peer Context & Automatic Cleanup (`src/session/input.rs`, `src/agent/request/mod.rs`)

This is the core mechanism for letting peers share working context *and* cleanly erasing that context when a peer exits.

#### Wire Placement in `src/session/input.rs`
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
    .chain(self.peer_context.iter())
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
    Alone --> ActivePeer: Peer A joins (hello / member lock live)
    ActivePeer --> ActivePeer: Peer A edits or sends note (tail digest refreshed)
    ActivePeer --> Alone: Peer A exits cleanly with no file edits (0 tokens immediately)
    ActivePeer --> ExitTombstone: Peer A exits or crashes after editing files
    ExitTombstone --> Alone: Next turn sent (1-line tombstone cleared, 0 tokens thereafter)
    note right of Alone
        peer_context = None
        --self-continuation fully active
    end note
    note right of ActivePeer
        Ephemeral tail digest (~200-400 tokens)
        transcript.json stays untouched
    end note
```

**Why tail placement is critical:**
1. **Prompt prefix cache preservation:** All prior turns in `self.items` stay byte-identical from index `0..len`. Changing `peer_context` only alters the final ~150–350 tokens at the tail, preserving OpenAI's cached prefix across the entire conversation.
2. **Zero `transcript.json` pollution:** `peer_context` is never pushed into `self.session.items` and never serialized to `transcript.json`.
3. **Automatic zero-token cleanup on peer exit:** `peer_context` is synthesized fresh before every model call from the peer bus's live in-memory state. The moment Peer A exits (`bye` or lock drop):
   * Peer A is removed from the active peer table.
   * If Peer A **never edited any file** overlapping this session's touched/claimed files, Peer A disappears completely (**0 tokens** on the next call).
   * If Peer A **did edit files** in this workspace, emit a single 1-line tombstone for **one** subsequent turn (`[peer a1b2 exited after editing: src/auth/mod.rs]`), then drop it completely on the turn after—so Peer B knows the workspace changed without carrying A's coordination chatter forever.

#### Rendered Format of `peer_context` (hard-capped to ~2,000 chars)
Only emitted when at least one other peer is active (or a 1-turn exit tombstone is pending):

```text
[harness · concurrent peer sessions in this workspace]
Peer a1b2c3d4 (running): "Tune HTTP/2 keepalive"
  claiming: src/auth/mod.rs
  edited: src/auth/mod.rs, src/agent/transport/http.rs
  note: "Moved client_builder to transport/http.rs; read_timeout is 185s"
  transcript (read-only): /path/to/.freehand/sessions/a1b2c3d4/transcript.json  # only if share_transcript=true

Rules:
- Populate `editing` on bash tool calls with workspace paths you intend to modify.
- Avoid editing files currently claimed by a peer; re-read files recently edited by a peer.
- Coordinate via `freehand peer say "message"` if needed.
```

#### Shared Full Context (Opt-In)
* By default (`share_transcript: false`), peers only share intent, claimed/edited files, and explicit `note`s—keeping token cost tiny and privacy predictable.
* When a user opts into full collaboration (`/peers share on` or `--peer-share`), a peer publishes its `transcript_path` (and `events.jsonl` summary) in `members/<id>.json`. The other model can then inspect full context **on demand** via `bash` (e.g. `jq` over the peer's `transcript.json`) rather than eagerly stuffing a second full transcript into every request.

#### Interaction with `--self-continuation` and `Mode::Api`
* **`Mode::Local` with `--self-continuation`:**
  * When `peer_context` is `None` (alone in workdir), `can_resume()` is completely unchanged.
  * When `peer_context` is `Some(_)`, hash `peer_context` into the continuation check—or simply treat `peer_context.is_some()` like `runner_context.is_some()` (send full local input so a cached WebSocket response never retains an expired peer's context!). Once the peer exits and `peer_context` returns to `None`, full-input cleans the socket cache and `--self-continuation` resumes automatically.
* **`Mode::Api` (`store: true`, `previous_response_id`):**
  * Because `Mode::Api` history is append-only on OpenAI's servers, ephemeral retroactive removal isn't possible server-side. Instead, append compact delta developer messages *only* when peer state materially changes (peer joined, peer edited files, peer note, peer exited). Document this behavioral difference clearly (full automatic context cleanup is a `Mode::Local` / `SELF` advantage).

---

## 5. CLI, TUI & Configuration Surface

### 5.1 Agent-Facing CLI Subcommand (`freehand peer ...`)
Mirrors `freehand mcp ...` in `src/bin/freehand/main.rs` so the model can invoke it via `bash` with zero extra tool schemas:
* `freehand peer list` — Print JSON array of live peers, their states, active claims, and recent observed edits.
* `freehand peer say [--to <id_prefix>] <message>` — Append a `note` event to the workdir's `events.jsonl` (uses `FREEHAND_SESSION` env var to identify sender).
* `freehand peer diff <id_prefix>` — Print the combined diff of a peer's observed edits in this workdir from the shared `undo.rs` snapshot repo.

### 5.2 TUI Integration (`src/bin/freehand/ui/`)
* **Header / status pill:** When ≥1 other peer is active in `cwd`, display a compact badge (e.g. `· 1 peer` or `· 2 peers` in the status bar).
* **Slash command `/peers`:**
  * `/peers` — List active peers, their current task/state, claimed files, and recently edited files.
  * `/peers share on|off` — Toggle publishing this session's `transcript.json` path to peers for full-context collaboration.
  * `/peers say <msg>` — Send a manual note from the user to peer sessions.
* **CLI flags & env vars (mirroring `--self-continuation` in `src/bin/freehand/main.rs`):**
  * `--parallel-reads [N]` / `FREEHAND_PARALLEL_READS` (default off / `1`) — Opts into intra-batch concurrent read waves vetted via `brush-parser` AST allowlist (default `N = 4` when passed without a value; also forwarded into Harbor `init` for pure A/B benchmarking with `TOOLS_BASE` unchanged).
  * `--peer-share` / `FREEHAND_PEER_SHARE` (default `false`) — Opt-in to publish this session's read-only `transcript.json` path to peers for full-context collaboration (also toggleable via `/peers share on|off`).
  * `FREEHAND_PEER_CLAIM_WAIT_MS` / `"peer_claim_wait_ms"` in `~/.freehand/config.json` (default `5000`, `0..=60000`) — Maximum wait on a conflicting peer file claim before returning `[conflict]` (`0` = immediate `[conflict]`).
  * *(Peering itself has no opt-out flag; it is always on for interactive TUI and ACP sessions sharing a `cwd`, and automatically omitted only in isolated headless runners like `examples/harbor.rs`.)*

---

## 6. Phased Implementation Plan

### Phase 1: `editing` Schema + Concurrent Intra-Batch Read Waves
**Goal:** Ship immediate speedups for single-session multi-read batches with zero peering complexity yet.

| File | Changes |
| --- | --- |
| `Cargo.toml`, `src/shell/classify.rs` | Add `brush-parser = "0.5"` (~133 KiB crate, ~0.5–1.5 MB binary) and implement `is_parallel_read_safe(cmd: &str) -> bool` with 2 KiB fast-reject cap, recursive pipeline/chain walk, `2>&1`/`2>/dev/null` redirect allowance, and fail-closed ~25-command read allowlist (<0.1 ms). |
| `src/shell/mod.rs` | Add `editing: Vec<String>` to `Args` (parsed unconditionally, only advertised in `TOOLS_ADVISORY` when peered); change `Runner::execute` to `&self`; add `Runner::max_concurrency(&self) -> usize`; switch `Local::executable` to `tokio::sync::RwLock<Option<PathBuf>>`. |
| `src/agent/request/body.rs` | Keep `TOOLS_BASE` (exact Freehand v2 schema, used for all solo runs even with `--parallel-reads`) and `TOOLS_ADVISORY` (adds optional writes-only `editing?: string[]`, promoted & latched only when peered); keep `prompt.txt` unchanged. |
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

### Phase 2: Peer Presence, Advisory File Claims & Pre-Exec Conflict Gating
**Goal:** Two concurrent Freehand processes in the same workdir discover each other, claim files before edits, and prevent blind overwrites.

| File | Changes |
| --- | --- |
| `src/peer.rs`, `src/peer/{store,claims,events,paths}.rs` | New module: workdir hash resolution, OS-locked member presence (`members/<id>.lock` + `.json`), normalized path overlap matcher (case-aware on Windows/macOS), atomic `claims.json` check-and-claim with RAII `ClaimGuard`, stale-lock pruning, `notify`-backed event watcher. |
| `src/lib.rs` | Expose `pub mod peer;`. |
| `src/agent/mod.rs`, `src/agent/tools.rs`, `src/acp/session.rs` | Attach `PeerHandle` to `Agent` for both TUI (`Agent::new`) and ACP (`acp::session::open`, while keeping ACP `session/load` strictly exact-`cwd`); run pre-exec claim/wait/conflict check when `!args.editing.is_empty()`; release via RAII guard on exit/cancel. |

**Tests:**
* Multi-process / multi-handle test: Peer A claims `src/auth/mod.rs`, Peer B attempts concurrent edit to `src/auth/mod.rs` → blocks/conflicts; Peer B read or edit to `src/ui.rs` proceeds immediately without waiting.
* ACP + TUI peering test: an ACP session and a TUI session on the same `cwd` discover each other on `src/peer/` and enforce overlapping file claims across both frontends.
* Crash-recovery test: drop/kill Peer A's lock file handle without sending `bye` → Peer B prunes Peer A's stale claim automatically on next check.
* Windows case-insensitivity & directory-prefix overlap tests (`src/` vs `src/auth/mod.rs`, `src/Auth.rs` vs `src/auth/mod.rs`).

---

### Phase 3: Ephemeral Tail `peer_context` & Automatic Exit Cleanup
**Goal:** Peers automatically share live intent/edits/notes in model context without busting prompt cache or leaking tokens after exit.

| File | Changes |
| --- | --- |
| `src/session/input.rs` | Add `peer_context: Option<Value>` serialized at the tail of `History::sendable()`; update `can_resume()` so `--self-continuation` never pins stale peer context. |
| `src/agent/request/body.rs`, `src/agent/request/mod.rs` | Pass synthesized ephemeral `peer_context` into `Request::turn(...)` (for `Mode::Local`) or emit compact delta developer messages (for `Mode::Api`). |
| `src/peer.rs` | Maintain live peer summary, unread notes, and 1-turn exit tombstones; enforce ~2,000-char render budget; drop exited peers cleanly. |

**Tests:**
* Wire-serialization test verifying `peer_context` appears at the tail of `input`, leaves earlier items byte-identical (prefix cache preserved), and is absent from `transcript.json`.
* Cleanup test: Peer A joins → appears in Peer B's next request; Peer A exits cleanly (no overlapping edits) → Peer B's next request has `peer_context == None` (0 extra tokens).
* Tombstone test: Peer A edits `src/auth/mod.rs` and exits → Peer B sees 1-turn tombstone, then 0 tokens on the following turn.

---

### Phase 4: Shared-Snapshot Diff Attribution, CLI & TUI Polish
**Goal:** Prevent peer edits from polluting `/diff` or confusing `/undo`, and expose ergonomic controls.

| File | Changes |
| --- | --- |
| `src/agent/live.rs`, `src/session/undo/mod.rs` | Broadcast `edited` events (`files`, `before`, `after`, `summary`) after `live.finish()` / `Turn::finish()`; skip redundant `Turn::boundary()` when no watcher/peer change occurred since the previous commit. |
| `src/session/undo/mod.rs`, `src/session/undo/embedded.rs`, `src/session/undo/restore/mod.rs` | Compare changed file blob OIDs in-process via `git2::Tree::get_path` against `peer_blobs` to render peer-only edits as 1-line collapsed notes (`Peer a1b2 edited <path>`), flag both-edited files explicitly (`Modified by both this session and peer a1b2`), and enrich `/undo` refusal messages with `"edited by peer <id>"`. |
| `src/bin/freehand/main.rs`, `src/bin/freehand/ui/{commands,view,startup}.rs` | Add `freehand peer list|say|diff` CLI subcommands; add `/peers` TUI slash command and status-bar peer count badge. |

**Tests:**
* End-to-end two-session test: Peer A edits `a.txt` while Peer B edits `b.txt` in the same repo → Peer B's turn diff attributes `b.txt` to B and excludes/labels `a.txt` as Peer A's edit; Peer B attempting `/undo` on a file later modified by Peer A gets the peer-aware refusal message.
* CLI test for `freehand peer list`, `freehand peer say`, and `freehand peer diff`.

---

## 7. Locked Design Decisions (Aligned with `design/worktree.md`)

1. **Claim conflict policy:** Short wait (`CLAIM_WAIT = 5000 ms` by default, configurable via `FREEHAND_PEER_CLAIM_WAIT_MS` or `"peer_claim_wait_ms"` in `~/.freehand/config.json`, `0` for immediate `[conflict]`) on `claims.json`; proceed seamlessly if the peer releases without modifying overlapping files, otherwise return `[conflict]` to the model so it re-reads finished edits cleanly, coordinates, or lets the user graduate via `/worktree`.
2. **Diff display & ownership for peer edits:** Show peer-only edits as a **1-line collapsed note** (`Peer a1b2 edited a.txt`, excluded from your undoable patch). Flag files edited by *both* sessions explicitly (`Modified by both this session and peer a1b2`)—both `/diff` and peered `/worktree` migration share this `git2` `peer_blobs` ownership check so neither hides conflicts nor auto-reverts a peer's changes in `main`.
3. **ACP peering scope:** Concurrent sessions inside `freehand acp` **always join `src/peer/`** on their `cwd`, so TUI and ACP sessions protect each other on file claims, diff attribution, and `/worktree merge`/`rm` guards (while ACP `session/load` stays exact-`cwd` per ACP protocol).
4. **Intra-batch read-wave guard:** Use `brush-parser` (`0.5`) from Phase 1 with a 2 KiB fast-reject cap (~30–100 µs parse + walk, well under `<1 ms`) and a fail-closed ~25-command recursive AST allowlist (handling chained pipelines, `cd && ...`, `2>&1`, and `2>/dev/null` cleanly while serializing opaque scripts like `python3`/`cargo`). Because solo `--parallel-reads` no longer needs `editing`, solo runs always keep pure Freehand v2 `TOOLS_BASE` (0 extra tokens and clean Harbor A/B benchmarks); `TOOLS_ADVISORY` (`editing?: string[]`) is used exclusively when peered.
5. **Worktree graduation handoff (`design/worktree.md`):** Peered `/worktree` moves only session-owned files (never touching peer-owned or both-edited files in `main`), broadcasts `bye` + drops `members/<id>.lock` on the old peer bus so remaining peers' ephemeral `peer_context` drops to 0 tokens, and joins the new worktree's isolated peer bus. Solo `/worktree` auto-cleans `main` only when `main` was clean at `turn[0].start` (prompting if pre-session WIP exists) and honors `.worktreeinclude` for gitignored configs like `.env`.
