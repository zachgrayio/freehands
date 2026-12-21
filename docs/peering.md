# Peering in a shared checkout

Peering lets independent Freehands sessions coordinate work on overlapping files. Sessions share the files on disk, not a conversation or interpreter. Each session has its own [code mode](collaborative-notebooks.md).

A path reservation prevents two agents from making overlapping **declared** edits at the same time. A second check rejects a proposed edit if another peer changed the path while the model was deciding what to do. The agent can then reread the file and revise its edit. Freehands does not merge patches or prevent undeclared writes by other programs.

## Try it

Use a disposable project directory and open two terminals there. Leave `FREEHANDS_HOME` at its default in both, or set it to the same directory. Run `freehands` in the first terminal and `freehands --tool javascript` in the second. Leave both sessions open.

Open **Peers** (`/peers` or `/outbox`) in either session. You should see yourself and one other participant. To check from a third shell in the same directory, run `freehands peer list`. If the other session is missing, check that both sessions started in the same directory, not just somewhere in the same repository.

### Try two changes to one file

Save the [five sample measurements](collaborative-notebooks.md#prepare-the-sample) as `routes.json` in the project directory before starting either task. Send one request to each session:

- **First session:** "In routes.json, add a boolean `cacheable` field set to `true` on the `/search` record. Preserve every other field and record."
- **Second session:** "In routes.json, add a boolean `streaming` field set to `true` on the `/export` record. Preserve every other field and record."

Both tasks edit `routes.json`. If one agent changes the file while the other is deciding how to edit it, Freehands rejects the second agent's stale proposal to write that path. The agent can then reread the file and try again. If the edits happen in sequence, you may see no conflict at all. Once both finish, check the file: the two affected records should each have their new field, and the five original measurements should be unchanged.

### Read the Peers tab

**Outbox** shows what the other agents plan to do. **Current locks** shows paths reserved right now. **Locks & edits** records recent activity, including releases. A plan is not a lock, and releasing a lock does not by itself prove that the file changed.

For example, in a larger project one agent is caching search results and another is streaming exports. The first has released `search.js`. The second still holds `export.js`, so a third agent could edit `search.js` but would have to wait to edit `export.js`.

![Peers shows a released reservation on search.js and an active reservation on export.js](images/peers.png)

The inspector is read-only. Use **Tab** to switch panes and select a participant to filter the activity. History begins when you connect. The desktop and [ACP](acp.md) join automatically, like the terminal. A one-shot task must opt in, for example `freehands exec --peer "Review the route changes"`.

Up to 16 sessions coordinate in one resolved working directory through local `iceoryx2` shared memory, without a broker. Separate Freehands homes prevent discovery but do not isolate files. Use a separate worktree when changes must stay independent.

### What to expect

| Situation | Behavior |
|---|---|
| Both agents read the same file | Neither waits. A read can see a change in progress. |
| Agents edit different files | Both edits can proceed unless a broader reservation covers both paths. |
| Another agent holds the target path | Freehands waits briefly, then checks again against the original observation. |
| Another agent has changed the path | Freehands rejects the stale edit before running it. The agent must reconsider the change. |
| You run a notebook cell | Freehands reserves the whole checkout for the cell, including reads. |

Keep edits narrow and run slow tests separately. Use the [outbox](#outbox-optional-plans) to explain a plan, not to claim ownership. For the measurements and their limitations, see the [peering benchmark](#peering-benchmark).

## Configuration

Defaults in [config.json](getting-started.md#settings):

```json
{"advertise_editing": true, "peer_claim_wait_ms": 5000}
```

`FREEHANDS_PEER_CLAIM_WAIT_MS` overrides the reservation wait (0 to 60,000 ms).

`--peer-share` lets a peer explicitly request up to 8 KiB of recent conversation. Leave it off to withhold excerpts. Public plans, tool descriptions and path activity are still shared. Never include secrets in them.

### Running without edit declarations

Workspace sessions advertise `editing` by default. To benchmark without edit declarations, set `"advertise_editing": false` in `~/.freehands/config.json`, set `FREEHANDS_ADVERTISE_EDITING=false`, or launch `freehands --advertise-editing=false`. CLI overrides environment, then configuration.

With the field disabled, peering still coordinates commands using a workspace-wide reservation. Holding a reservation does not establish who changed a file. In either mode, undeclared changes observed during commands are **Unknown**, not local edits; changes outside commands are **External** when no peer evidence overrides them. Neither grants Undo or an ACP tool diff. Snapshots remain enabled. Without write declarations, even real writes may be unattributed.

## Write intent starts with the model

Freehands exposes the selected [code mode](collaborative-notebooks.md) as a tool. Each mode takes `action` and, for evaluation, `code`. All support optional `description` and `timeout_s`.
Workspace sessions use `editing` for the paths a command intends to change, even when working alone. A read needs no `editing` field. For example, a Bash call that writes to `src/parser.rs` would declare that path:

```json
{
  "action": "eval",
  "code": "echo 'mod tests;' >> src/parser.rs",
  "description": "Register the parser test module",
  "editing": ["src/parser.rs"]
}
```

[Freehands](../src/agent/tools.rs) reserves `src/parser.rs` **before running the tool**.
It doesn't infer intent from shell syntax or ask the model to call a lock tool.
The model gets output and exit status, or a conflict instead of execution.

## Outbox: optional plans

An agent can start work without claiming ownership or waiting for a reply.
Use the outbox for intent that isn't clear from the current tool description
or the paths being edited.

The **Peers** tab shows published notes, not other sessions' files. A resumed session does not automatically republish an old plan. The `peer context` JSON field is `outbox_md`; `shared_md` remains a compatibility alias.

**Agent A publishes a plan.** Each session has its own
`$FREEHANDS_SESSION/outbox.md`. A can publish a one-line plan alongside a useful
read, before touching shared code. No separate planning round or acknowledgement
is needed. The outbox lives outside the checkout: do **not** include it in
`editing`. Update the note when the plan changes, not every turn. Freehands
never fills it from the user's prompt. Never share the prompt or secrets.

```bash
echo 'Replacing legacy_codec with codec_core to remove duplication.' > "$FREEHANDS_SESSION/outbox.md"
git grep -nF legacy_codec -- src
```

**Freehands broadcasts changes.** It checks the file at the start of a turn and
after each serial tool call, including OCaml `eval`, before the next command runs.
A changed note goes out in `Status`. Peers replace their cached copy and the **Peers** view
updates immediately. The agent clears or deletes the file to withdraw its plan.
Invalid UTF-8 or more than 1 KiB leaves the last valid note in place.

**Agent B sees the plan on its next model request.** Freehands appends a short
[peer digest](../src/peer/notes.rs) after the conversation, leaving the cached
prefix and local transcript alone.

For example, if A announces a move from `legacy_codec` to `codec_core`, B can target `codec_core`, update its own plan, or ask A a question:

```bash
freehands peer context a1b2c3d4
freehands peer say --to a1b2c3d4 'Will codec_core support streaming?'
```

Unchanged plans aren't repeated. If a plan won't fit the 2,000-character digest,
B gets the `context` command instead. Directed notes still use the public bus;
transcript excerpts require opt-in and an explicit context request.

In SELF mode, `prior edit` means the peer's last reported generation and paths
match the previous request. It does **not** mean the file itself is unchanged.
For example, an OCaml edit can use `replace_once (read path)` with the expected
text inside the write call. If the text no longer matches or the reservation is
rejected, inspect the affected code before retrying.

## How Freehands detects stale edits

A **reservation** says who is editing now. A **generation** is a counter that
starts at 0 for each running agent instance. In this example, A has already
recorded seven batches of changes. B remembers **A's generation 7** when it
asks the model what to do next.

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

If A made no changes, B can proceed after the recheck. If B requested `README.md`
instead, it could start **while A was editing**. Serializing every command would
make unrelated work wait and still wouldn't catch a stale proposal.

## What gets locked

| Mechanism | Held for | Purpose |
|---|---|---|
| Roster gate | One short state update | Make checking and claiming indivisible. Never run a tool or Git under it. |
| Path reservation | Declared edit through final checkpoint | Exclude overlapping declared edits, including during sleeps. Run long tests separately. |
| Private Git lock | Snapshot operations | Protect the shared snapshot index and history, not the working files. |

The roster and each session's state are shared records called **Blackboards**.
The [gate](../src/peer/roster/gate.rs) is the roster's exclusive writer. Each
session owns its claims and change history. Unlike [Lamport's Bakery
algorithm](https://doi.org/10.1145/361082.361093), there are no tickets or FIFO
guarantees. Monotonic clocks bound waits, not priority.

Before each model request, Freehands records the membership **epoch** and each
peer's `(instance, generation)`. Retries use that same observation:

```text
if editing was offered and empty: run without a reservation
paths = normalize(editing)                 # widen oversized claims to .
with roster writer, or return WAIT:
    if recovery invalidated this observation:          return STALE
    if membership changed:                             revalidate (below)
    if members still owe acknowledgements:              return WAIT
    if needed history expired or newer changes overlap: return STALE
    if an active reservation overlaps:                  return WAIT
    publish my reservation
run the tool and verify the result outside the gate
with roster writer:
    publish observed changes and clear my reservation in one update
```

For model tools, check surviving peers from their observed generation and newcomers from zero. The roster sums departing instances' final generations. If the increase exceeds the sum B observed for departing peers, B missed work and its request is stale. This also catches a writer that joined and left during inference. An idle peer joining or leaving does not invalidate a model tool call. Restore and worktree operations still require an unchanged roster.

- On **WAIT**, Freehands retries on wakeup or a short timer. Timeout (default 5 s) or **STALE** returns a conflict. The model resolves it, not an automatic merge.
- Freehands sorts [paths](../src/peer/paths.rs) by NUL-separated components, collapses descendants and scans both lists in linear time. `src/api` covers `src/api/x`, not `src/api.rs`. `.` covers everything.
- When `editing` is offered, omitted or empty `editing` takes **no reservation**.
  Reads neither wait for nor block edits, even to the same file.
  A read may see a file mid-edit. It does not refresh the original observation
  for a later write in the same response. A peer joining during an edit sees
  the reserved paths, not a whole-workspace claim.

Run polls, builds and tests separately from edits. They can observe concurrent
changes, and their own tools may serialize work (for example, Cargo's target
lock). If a command intentionally changes source files, declare them. This is
cooperative, not a sandbox: undeclared writes can race. Snapshot verification
still records observed changes without claiming authorship for a read.

### Conflict reports

A stale write **does not run**. When a peer change overlaps a declared edit,
Freehands may include up to 4 KiB of text patches in the model's rejection
result. It compares the last verified local command boundary with a fresh
preview, not the peer's transcript. Only modified files named exactly in
`editing` qualify; declaring a directory does not include its children.
These changes may include other edits and are not evidence of authorship.
Check current contents before retrying. A guarded replacement can do that
in the write itself. Nothing is automatically retried or reserved by the preview.

`events.jsonl` records `peer_admission` for contested or peered tool waves,
including the request number, command and start counts, outcome, and, when
applicable, claim time (`wait_s`) and rejection reason. Invalid arguments are
reported separately from conflicts. These diagnostics are not model input.

The roster layout changed in protocol v2. Close older sessions in the same
checkout before upgrading; incompatible participants cannot join the group.

## From Git objects to generations

When snapshots are enabled, Git initializes a private repository. [Embedded
libgit2](../src/session/undo/embedded.rs) checkpoints each command or parallel
read batch in-process, with CLI fallback for unsupported staging. Your project's
index and commits stay untouched. **Blobs** store content; **trees** map names
and modes to blobs or subtrees. Unchanged objects are reused.

When a new ignore rule covers previously captured files, the next turn drops them from the private index unless the project itself tracks them. This does not delete working files, change project staging or rewrite old snapshots.

For an intentional write to an ignored file, name the **file** in `editing`, for example `target/report.txt`. Freehands checks existence, size and modification time before and after the command. A change produces a path-only `Ignored:` notice, not a patch or an Undo action. Directories are not scanned for ignored children. Ordinary builds and IDE autosaves stay quiet. Metadata checks can miss a same-size rewrite that preserves the timestamp.

Here's how A goes from **generation 7 to 8** in the example above. The number
belongs to A, not to the Git tree. One batch is one serial tool call or one group
of parallel reads checked together.

```mermaid
flowchart TD
    Start["Agent A starts at generation 7"] --> T1["Before tree"]
    T1 -->|Run Bash| T2["After tree"]
    T1 -->|README.md| R["Blob A - unchanged"]
    T2 -->|README.md| R
    T1 -->|src/parser.rs| P[Blob B]
    T2 -->|src/parser.rs| Q[Blob C]
    P --> D["src/parser.rs changed"]
    Q --> D
    D --> G["Agent A publishes generation 8"]
```

The final [tree comparison](../src/session/undo/evidence.rs) determines which
paths changed. File notifications only drive live previews. A publishes the
changed paths and advances its [counter](../src/peer/state.rs) **once**, whether
one file changed or ten. If the trees match, A stays at **7**. If verification of a reserved write
fails, A advances to **8** with `.` (the whole checkout) as potentially changed.

### Is B's proposed edit still valid?

B recorded A at **7**, so Freehands checks only A's newer path lists in shared
memory, without opening Git. Generation **8** lists `src/parser.rs`. That makes
B's parser edit stale, but doesn't block an edit to `README.md`.

Each agent keeps up to **32 change batches**. Its history and active reservation
share a total budget of **128 paths and 4 KiB of path data**. Large batches can
push older ones out sooner. If any batch B needs is missing, Freehands can't rule
out an overlap. It rejects the command before the tool runs so B can reread and replan.

### Why can't B undo A's edit?

Suppose B runs `cat README.md` while A saves `src/parser.rs`. B's checkpoints
cover the whole workspace, so they show that the parser changed during B's command.
They don't prove B changed it.

Freehands compares each session's declared edit paths with its before-and-after
checkpoints. If they confirm A made the edit, B sees a green **Peer A edited
`src/parser.rs`** notice. B's `/undo` won't revert it. Shared or uncertain edits
are also excluded from automatic Undo.

Between turns, the terminal shows a green, read-only **Peer - Turn changes**
card for each completed peer prompt with verified edits. Expand a file to
review its patch. The card uses the peer's recorded checkpoints, not today's
working tree, and omits the prompt text and edits already shown as peer notices.

## IPC: state versus messages

**Blackboards decide admission. Messages explain activity.** A missed broadcast
cannot grant a reservation. These are the logical fields, not JSON on the wire:

```text
roster    { workspace, epoch, revision, members[session, instance, joining, active] }
s/<sid>   { epoch, instance, command, active paths, generation, changes, evicted_through }

Envelope  { workspace, session, instance, seq, kind }
Snapshot  { title, phase, task, outbox_md?, edited, share_transcript }

bus       Hello(join, reply_to?, epoch, generation, snapshot) | Status(snapshot)
          Edited(epoch, generation, files, before, after, summary)
          Note(to?, text) | Bye(reason?)
p/<sid>   ContextReq(request, target, include_recent) | Relay(request, target, to?, text)
          -> ContextRes(request, target, epoch, generation, latest_seq,
                       snapshot, active_paths, notes, excerpts)
```

[Bus and RPC frames](../src/peer/bus.rs) use a 16-byte `FHIO` header (version and
length) and a validated `rkyv` envelope. Here `Snapshot` means public status,
not a Git tree. `Hello` replies match a join ID. `seq` counts broadcasts, not
edits. Wake events tell workers to drain messages. A gap triggers a targeted
[context refresh](../src/peer/roster/gate/worker/exchange.rs), not a replay of every note.

## Leaving, crashing and moving

- **Membership:** Joining or leaving advances the epoch. New writes wait for acknowledgements. Resuming a session creates a new instance, so old observations cannot authorize edits.
- **[Crash recovery](../src/peer/roster/gate/recovery.rs):** A timeout never frees a claim. Freehands confirms the owner has exited, checks that tracked children have stopped and verifies the workspace before retiring the writer and advancing the epoch. Missing proof keeps writes blocked.
- **[Worktrees](../src/peer/lifecycle.rs):** Freehands reserves affected checkouts in a stable order and releases partial reservations before retrying. Moving a session switches its peer group.

## Peering benchmark

Does coordination help two agents finish a shared change sooner? In this
historical PeerBench pilot (V10), two ACP sessions started together in a fresh
checkout. Each got a different feature to implement and its own OCaml notebook.
Both configurations used the same Freehands binary and GPT-6.3-Astra at high
reasoning effort. **Peered** sessions shared `FREEHANDS_HOME` so they could
discover each other. **Unpeered** sessions used separate homes but still saw
each other's changes on disk.

We graded the final shared patch against both features using the
[CooperBench shared-checkout protocol](../evals/peerbench/README.md#cooperbench-shared-checkout-pilot).
The scores below were identical with and without peering.

| Scenario | Checks passed | Unpeered time | Peered time | Unpeered cost | Peered cost |
|---|---:|---:|---:|---:|---:|
| Jinja 1465 - groupby | 2/2 | 53.61 s | 52.01 s | $0.444 | $0.441 |
| Chi 27 - patterns | 2/2 | 74.38 s | 64.38 s | $0.616 | $0.584 |
| Jinja 1559 - translation | 2/2 | 180.14 s | 163.89 s | $1.149 | $1.026 |
| Click 2800 - cleanup | 2/2 | 181.22 s | 87.53 s | $1.326 | $0.806 |
| Chi 56 - methods | 1/2 | 368.23 s | 303.24 s | $3.328 | $2.771 |
| **Total** | **9/10** | **857.58 s** | **671.05 s** | **$6.863** | **$5.628** |

Time runs to the last agent's handoff, excluding setup and grading. Costs are
estimates in USD summed over both agents. Across all five scenarios, model
calls fell from 132 to 112, input tokens from 3,131,284 to 2,217,490 and output
tokens from 69,561 to 58,768 (including 27,560 vs. 20,802 reasoning tokens).
The [README reductions](../README.md#peering-on-vs-off) use the unrounded
[per-run measurements](../evals/peerbench/peering-v10.csv): subtract the peered
total from the unpeered total and divide by the unpeered total.

| Savings vs unpeered Freehands | All 5 scenarios | Without Click | Click alone |
|---|---:|---:|---:|
| Wall time | **21.8%** | 13.7% | 51.7% |
| Input tokens | **29.2%** | 20.9% | 66.1% |
| Reasoning tokens | **24.5%** | 15.6% | 61.6% |
| Estimated cost | **18.0%** | 12.9% | 39.2% |

[The Codex comparison](benchmarks.md#peerbench) used different trials.

**Why report results without Click?** It accounted for 93.69 of the 186.53
seconds saved. Both patches passed the official checks, but only the unpeered
patch passed a later check for releasing a parent resource after child parsing
failed. That extra check was not part of the score. On Chi 56 both patches
returned one comma-separated `Allow` value where the grader expected two
separate values. Excluding both Click and Chi 56, the remaining three pairs
still took 9.0% less time and cost 7.2% less with peering.

These were five cases selected for overlapping changes, with one completed run
per configuration per case. The runs were not all simultaneous. Request reuse
also differed: 122 unpeered requests used `previous_response_id` and no peered
requests did (`incremental` in the CSV). The measurements compare those two
configurations, not the effect of any single coordination mechanism or a
predicted speedup for other workloads.
