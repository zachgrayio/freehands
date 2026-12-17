# How Freehand peers coordinate

TUI and ACP sessions with the same Freehand home and resolved working directory
join automatically (up to 16 sessions). They use local `iceoryx2` shared memory,
not a broker. Each worktree has its own group.

```mermaid
flowchart LR
    A[Session A] <--> R["Roster · members and epoch"]
    R <--> B[Session B]
    A -->|writes| S["A's state · claims and changes"]
    S -->|reads| B
    B -->|writes| T["B's state · claims and changes"]
    T -->|reads| A
    A <--> M["Bus · plans and activity"]
    M <--> B
    style M stroke-dasharray: 5 4
```

**Plans are advisory.** After each serial Bash call, Freehand checks
`$FREEHAND_SESSION/shared.md` (1 KiB UTF-8). Replacing the note broadcasts a
new plan; emptying or deleting it withdraws the plan. Use **F2** or `/peers`
to inspect peers. A note like “Removing `legacy_codec`; extend `codec_core`
instead” can prevent a conflict that file locks cannot detect.

**Only the roster and session state control admission.** Each is a shared
record (Blackboard). A session writes only its own state. Joins and departures
advance the roster epoch; members must acknowledge it before new writes start.

## Two writers, one file

```mermaid
sequenceDiagram
    participant A as Agent A
    participant G as Roster gate
    participant B as Agent B
    Note over A,B: Both requests see A at generation 7
    A->>G: Reserve src/api.rs
    G-->>A: Granted, gate released
    B->>G: Reserve src/api.rs
    G-->>B: Wait for A
    Note over A: Edit src/api.rs and verify checkpoint
    A->>G: Publish generation 8 and clear claim together
    A-->>B: Wake waiting peer
    B->>G: Retry with original observation
    G-->>B: Stale, do not run Bash
    Note over B: Reread file and prepare a fresh edit
```

The [gate](../src/peer/roster/gate.rs) is an exclusive roster writer held only
for short checks and updates. The **reservation** lasts through the entire
command and checkpoint, including sleeps. Keep tests and builds separate from edits.

## Admission algorithm

```text
paths = normalize_and_fit(editing)        # oversize or solo → whole workspace
with try_roster_writer() or WAIT:        # release on every exit
    if membership changed since request: return STALE
    if acknowledgements pending:         return WAIT
    if any peer history expired or newer changes overlap paths: return STALE
    if any active claim overlaps paths:  return WAIT
    publish my claim(paths)
run Bash and verify checkpoint           # outside the gate
with roster_writer():
    publish changes and clear claim in one update
```

**WAIT** retries with the *original* observation after a wakeup or short delay
(5 s default deadline). **STALE** or timeout means Bash never ran. Reread and
replan rather than merging automatically.

### Why not Lamport's Bakery algorithm?

[Lamport's 1974 paper](https://doi.org/10.1145/361082.361093) orders contenders by
`(ticket, process ID)`. Freehand uses the Blackboard's exclusive writer instead:
the check and claim cannot race, but waiters have **no FIFO guarantee**.
Generations track changes, not queue positions.

## Implementation notes

- [Paths](../src/peer/paths.rs): sort normalized, NUL-separated components, collapse descendants, then scan both lists in linear time. `src/api` covers `src/api/x`, not `src/api.rs`. `.` covers everything.
- [Freshness](../src/peer/state.rs): each request records the epoch and each peer's instance and change generation. Compare only newer changes (up to 32 retained). Oversized claims widen to `.` **before** comparison.
- [Scope](../src/peer/mod.rs): peered Bash calls with empty `editing` take no claim. Solo calls reserve `.` in case a peer joins. Reservations do not block external editors or undeclared writes.
- [Crash recovery](../src/peer/roster/gate/recovery.rs): confirm owner death, check tracked children have stopped, reverify the workspace, then retire the instance and advance the epoch. Missing proof keeps writes blocked.
