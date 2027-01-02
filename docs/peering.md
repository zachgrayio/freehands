# Peering in a shared checkout

Freehands sessions can work on overlapping tasks in one checkout. Each has its own conversation and [code modes](code-modes.md). Agents reserve paths before editing; if a peer changes a target while the model is planning, Freehands rejects the stale write so the agent can reread the file.

See [Benchmark results](benchmarks.md#peering-on-vs-off) for peering on/off measurements and [PeerBench](benchmarks.md#peerbench) for multi-agent code-mode results.

## Try it

Open two terminals in the same directory with the same `FREEHANDS_HOME`. Run `freehands` in one and `freehands --tool javascript` in the other. Open **Peers** (`/peers` or `/outbox`) to see both sessions. Use **Tab** to switch panes and select a participant to filter activity. History starts when you connect.

For example, ask one agent to cache search results and the other to stream exports. **Outbox** shows their plans. **Current locks** and **Locks & edits** show that one agent has released `search.js` while the other still holds `export.js`.

![Peers shows a released reservation on search.js and an active reservation on export.js](images/peers.png)

The terminal, desktop and [ACP](acp.md) join automatically. For one-shot tasks, use `freehands exec --peer "Review the changes"`. Run `freehands peer list` from the same directory to check discovery.

## What to expect

| Situation | Behavior |
|---|---|
| Both agents read the same file | Neither waits. A read can see a change in progress. |
| Agents edit different files | Both edits proceed unless a broader reservation covers both paths. |
| Another agent holds the target path | Freehands waits briefly, then rechecks against the original observation. |
| Another agent changed the path | Freehands rejects the stale edit before running it so the agent can replan. |
| You run a notebook cell | Freehands reserves the whole checkout for the cell, including reads. |

Keep edits narrow and run slow tests separately. [Outbox notes](#outbox-optional-plans) communicate intent, not ownership. Peering is cooperative—it cannot prevent undeclared writes or edits by external programs.

Up to 16 sessions coordinate through local `iceoryx2` shared memory. Separate Freehands homes prevent discovery but do not isolate files; use a separate Git worktree for isolation.

## Configuration

Defaults in [config.json](getting-started.md#settings):

```json
{"advertise_editing": true, "peer_claim_wait_ms": 5000}
```

- `FREEHANDS_PEER_CLAIM_WAIT_MS` overrides the reservation wait (0 to 60,000 ms).
- `--peer-share` (or `/peers share on|off` in chat) lets a peer request up to 8 KiB of recent conversation via `freehands peer context`. Leave it off to withhold excerpts; public plans, tool descriptions and path activity are still shared, so never include secrets in them.
- Setting `"advertise_editing": false`, `FREEHANDS_ADVERTISE_EDITING=false`, or `--advertise-editing=false` omits the `editing` schema field and falls back to workspace-wide reservations. Without write declarations, changes during commands are recorded as **Unknown** (and external changes as **External**), neither granting automatic Undo nor an ACP tool diff.

## Write intent starts with the model

Workspace sessions expose an `editing` field on each [code mode](code-modes.md) tool for paths a command intends to change, even when working alone. Reads need no `editing` field. For example:

```json
{
  "action": "eval",
  "code": "echo 'mod tests;' >> src/parser.rs",
  "description": "Register the parser test module",
  "editing": ["src/parser.rs"]
}
```

[Freehands](../src/agent/tools.rs) reserves `src/parser.rs` **before running the tool**, without inferring intent from shell syntax or asking the model to call a separate lock tool. The model receives either command output or a conflict before execution.

## Outbox: optional plans

Agents can share high-level intent without claiming ownership or waiting for a reply. Each session has its own `$FREEHANDS_SESSION/outbox.md` outside the checkout (do **not** include it in `editing`, and never put secrets or the user prompt there):

```bash
echo 'Replacing legacy_codec with codec_core to remove duplication.' > "$FREEHANDS_SESSION/outbox.md"
git grep -nF legacy_codec -- src
```

Freehands checks `outbox.md` at turn start and after each serial tool call, broadcasting changes (up to 1 KiB UTF-8) to peers and the **Peers** view. Clearing or deleting the file withdraws the plan; resumed sessions do not automatically republish old notes.

Peers see changed plans in a short [peer digest](../src/peer/notes.rs) appended after their conversation (leaving the cached prompt prefix intact) and can inspect or message a peer directly:

```bash
freehands peer context a1b2c3d4
freehands peer diff a1b2c3d4
freehands peer say --to a1b2c3d4 'Will codec_core support streaming?'
```

In SELF mode, `prior edit` in a digest means the peer's last reported generation and paths match the previous request—not that the file itself is unchanged. Guarded writes (such as `replace_once`) protect against concurrent changes when retrying.

## How Freehands detects stale edits

A **reservation** says who is editing now. A **generation** is a per-instance counter incremented once per verified batch of changes. Before each model request, Freehands records the membership epoch and each peer's `(instance, generation)` and checks retries against that same observation:

```mermaid
sequenceDiagram
    participant A as Agent A
    participant G as Roster gate
    participant B as Agent B
    Note over A,B: B starts a model request and records A at generation 7
    A->>G: Reserve src/parser.rs
    G-->>A: Granted, release gate
    Note over A: Run Bash
    B->>G: Reserve src/parser.rs
    G-->>B: Wait, A holds this path
    Note over A: Verify Git checkpoint
    A->>G: Publish generation 8 and clear reservation together
    A-->>B: Wake up
    B->>G: Retry using A's original generation 7
    G-->>B: Stale, do not start Bash
    Note over B: Reread src/parser.rs and replan
```

If A made no changes, B proceeds after rechecking. If B requested `README.md` instead, it runs **while A is editing**. Path matching is component-aware (`src/api` covers `src/api/x`, not `src/api.rs`; `.` covers the whole checkout).

| Mechanism | Held for | Purpose |
|---|---|---|
| [Roster gate](../src/peer/roster/gate.rs) | One short shared-memory state update | Make checking and claiming indivisible. Tools and Git never run under it. |
| Path reservation | Declared edit through final checkpoint | Exclude overlapping declared edits without serializing unrelated work. |
| Private Git lock | Snapshot operations | Protect the private snapshot repository, not working files. |

Shared-memory **Blackboards** decide admission; broadcast messages (`Hello`, `Status`, `Edited`, `Note`, `Bye`) only explain activity, so a missed message never grants an unsafe reservation. Each agent retains up to 32 change batches (capped at 128 paths / 4 KiB total); if required history was evicted or a departing peer published unseen changes, admission returns stale rather than guessing.

When a stale write is rejected, Freehands does not execute the command and may include up to 4 KiB of text patches for modified files named explicitly in `editing` (compared against the last verified local boundary, not peer transcripts) so the model can replan cleanly.

## Checkpoints, Undo and lifecycle

- **Private Git snapshots:** [Embedded libgit2](../src/session/undo/embedded.rs) checkpoints each command or read batch in a private repository without touching your project's index or commits. Final [tree comparison](../src/session/undo/evidence.rs) publishes which paths actually changed and advances the session's generation once per batch.
- **Git-ignored edits:** For individual files declared in `editing`, Freehands checks existence, size and modification time. Local `Ignored:` rows show Created or Deleted with the file size, or Modified with the byte delta. Peers see only the path. Ignored files don't get Git checkpoints or Undo actions.
- **Ignored text edits:** In live desktop and terminal chat, a declared file such as `target/report.txt` gets an ordinary read-only `· Ignored` row with line counts and expandable hunks. A single-file inline preview shows up to three changed lines. This requires a successful notebook `write` report for that path in the same cell and a matching final text fingerprint. A declaration alone, a watcher notification or a shell command cannot trigger it. A later build overwriting the file with different content invalidates the preview. No Undo.
- **Limits and privacy:** Only declared, regular UTF-8 files are eligible. No directory scans or symlinks. Binary data, common secret filenames (including `.env`, `.env.*`, `.pem` and `.key` files), deletes, unconfirmed changes and unavailable previews stay metadata-only. Limits: 256 KiB per version and 4 MiB per turn, counting repeated edits. **Other files may contain sensitive lines that appear on screen.** Preview content stays in memory, out of saved patches, peer messages and model input. Tool output is separate and can still expose file contents.
- **Per-peer Undo attribution:** Comparing declared paths with before/after checkpoints attributes verified peer writes, showing a green **Peer edited** notice and excluding peer or uncertain changes from local `/undo`. Between turns, chat shows a read-only **Peer `<id>` · Turn changes** card for completed peer prompts with verified edits.
- **Membership and crash recovery:** Joining, leaving or resuming creates a new epoch/instance. Timeouts never release a claim: [crash recovery](../src/peer/roster/gate/recovery.rs) verifies the owner and tracked children have exited and reconciles the workspace before retiring the writer. [Worktree moves](../src/peer/lifecycle.rs) reserve affected checkouts in a stable order and switch peer groups cleanly.
- **Stale startup state:** A reboot can leave a service descriptor on disk without its shared memory. Freehands keeps stable workspace names and checks for surviving owners before reclaiming that roster under the lifecycle locks. Unix keeps the active command ID in a separate node-scoped shared-memory slot; Windows checks the session job. Known interrupted writers still block admission until their children exit and the workspace is reverified. If the roster cannot safely be replaced or opening times out, startup warns and continues without peering for that session. Avoid concurrent edits in that mode. Worktree reservations and coordinated handoffs still require admission.
