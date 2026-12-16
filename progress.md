# Concurrent reads — implementation progress

**Current:** [Windows and Debian verification](#current-verification--control-retries-and-held-claim-publication) passed. Automatic peering and worktrees are gated on native macOS validation. Earlier entries below are chronological.

**Phase 1 implemented.** [Scope and acceptance criteria](design/concurrent_reads_and_peering.md#phase-1-editing-schema--concurrent-intra-batch-read-waves). Serial execution remains the default. Use `--parallel-reads` for four reads, `--parallel-reads N` for an explicit positive limit, or export `FREEHAND_PARALLEL_READS=N`.

| Work | State |
| --- | --- |
| Bash classification | Complete. `brush-parser` checks all stages of each command. Unknown commands, opaque syntax, transcript access, declared edits, and commands over 2 KiB run alone. This is scheduling, not sandboxing. |
| Schema | Complete for solo sessions. Accept optional `editing` without advertising it. The base Bash schema and prompt remain unchanged. The advisory schema latches on first contact. |
| Local and ACP | Complete. Bound concurrency per runner, synchronize launcher discovery, and keep active process samples separate. |
| Scheduler | Complete. Preserve serial barriers and output paths. Stream completions immediately; record history, journal, and telemetry in request order. Drain active children on cancellation and skip queued calls. |
| Workspace verification | Complete. Use one Live boundary per wave. Report unexpected changes for the whole interval, not a particular command. Tested undo of an unexpected write. |
| Terminal UI | Complete. Match running rows by call ID and update the active count. Tested reverse completion order. |
| Harbor | Complete offline. Dispatch requests by ID, serialize pipe writes and transcript synchronization, and allow concurrent container exec. Set `max_parallel_reads` or use the environment variable for A/B runs. |

## Verification

- `bash tools/check.sh full Debian` passed formatting, whitespace, strict Clippy, and all enabled Rust tests. Windows: 203 passed. Debian WSL: 207 passed. Three timing benchmarks excluded per platform.
- `bash tools/check.sh fast --lib typical_pipeline_latency -- --ignored --nocapture` passed separately on both platforms. Median classification time for the example pipeline: 34 µs on Windows and 29 µs on Debian WSL (debug). The 1 ms assertion failed alongside the full concurrent Debian test suite (1–5 ms); it is now an isolated benchmark. These measurements do not establish a latency bound under load.
- Three real 300 ms Bash sleeps completed in 363 ms including session save in a targeted Windows run. The integration tests also cover the concurrency cap, barriers, output order, cancellation of two active processes, and skipped queued work.
- `python -m unittest evals.test_harbor` passed all 4 offline tests in the Debian Harbor environment. The overlap test received IDs 2 then 1 with one transcript upload and one download.

## Remaining scope

No live Docker/model A/B run or macOS verification yet. Phase 1 does not activate peering or change worktree behavior.

## Phase 2 — original bring-up (superseded by runtime integration below)

- **Resolved on Windows and Debian:** pinned the [middleware repair](https://github.com/zachgrayio/iceoryx2/commit/cd8bc37dc38bdad2505e5858f2df60d4132dca2d) and re-enabled the mandatory `Writer` + `EntryHandleMut` crash test. Native macOS is still a shipping gate. The existing `.github/workflows/terminal.yml` includes the native macOS suite on pull requests and manual dispatch.
- **Test builds only:** `src/peer` now includes roster membership, reservation and freshness checks, the process worker, and an explicit async reservation guard tested with real Bash and Git. `bus.rs` implements validated wire frames, not live delivery.
- **Not shipping yet:** no automated registration in TUI or ACP, no production `Live`/undo hooks, and no Markdown broadcast, bus delivery or RPC. No Freehand commits or pushes made for this repair.

### Original failure (superseded)

On `iceoryx2` 0.10.1 and unmodified fork main `3ae8a5f14`, killing a writer holding `EntryHandleMut` left its producer unavailable even after dead-node cleanup. The reader could still see revision 41. Opening another writer did not repair the producer. Never replace the live roster or steal a producer on timeout.

### Middleware repair — pushed

- Reproduced on unmodified fork `3ae8a5f14`. Release abandoned producers in the dead-port cleanup callback before freeing the exclusive writer slot. Preserve the last published cells. Added multi-entry conformance coverage.
- Local fork: both real crash modes passed on Windows and Debian. Fork Blackboard conformance: 515 passed on Windows, 530 on Debian. Windows rerun used a temporary subdirectory in the empty test nodes directory to avoid the test harness cleanup error; removed afterward. Strict fork library Clippy and all five focused node-death cases passed after removing a redundant cast.
- Pushed and verified `zachgrayio/iceoryx2` `main` = `cd8bc37dc38bdad2505e5858f2df60d4132dca2d`. Pinned Cargo to the full Git revision; entry recovery is now an ordinary non-ignored test.

### Remote verification

Remote Git dependency verified (11 Windows and 12 Debian peer tests passed, including both mandatory crash cases). This supersedes the earlier Windows/Debian gate failure. macOS remains outstanding, so no automatic activation. Next: live per-session boards and roster-gated admission with complete membership vectors and a solo dispatch barrier.

### Admission transactions — initial tests passed

`src/peer/roster/gate.rs`: named nodes, per-session writer + persistent peer readers, short exclusive roster transactions, epoch acknowledgments, complete observation vectors, overlap/freshness checks, atomic completion, explicit departure. Solo dispatch conservatively publishes `.` at dispatch rather than waiting for a join. No gate held over IPC waits or a running command.

Passed on Windows and Debian: two join/completion orderings, stale solo requests, gate contention, three participants across two OS processes (simultaneous disjoint claims, both blocked overlaps, stale rejection after release, retry with new observation). This is still a test-build subsystem, not a shipping Bash guard. Next: idle vs interrupted process death, event-driven waking, and worker integration.

### Crash retirement

Confirmed idle cleanup, holding cleanup evidence across gate contention, same-session restart with a new instance ID, and quarantine of a killed editing peer passed on Windows. Recovery never treats missing registry data as proof of death. Interrupted edits remain blocked until child quiescence and workspace revalidation can be established. No automatic unlock is implemented. Next: verify on Debian, test native WaitSet and control channel.

### Native event worker — stress testing

- Added an isolated `freehand-ipc` thread with bounded command and reply channels, explicit control listener, disabled middleware signal handling, per-session workspace listeners, and peered liveness timers. The idle and interrupted peer tests passed on Debian too. Runtime ownership and the command guard are not wired into production.
- Debian parallel tests exposed a process-wide `umask` change inside iceoryx2 Unix datagram `bind`. Use `unshare(CLONE_FS)` on the dedicated Linux thread before creating listeners, or refuse startup. No concurrent permission failures in 12 repeated runs after isolation. Need a native solution/test for macOS before enabling it. Windows diagnostics still report `SetFileSecurityA` file-not-found on virtual datagram cleanup; verify ACLs separately.
- Stress runs also exposed transient cleanup contention and incomplete Blackboard initialization. Retry contention as uncertain; after possible corruption, bounded retries are open-only and never create a replacement.

Twenty consecutive parallel peer suites passed on Windows (18 tests/run) and Debian (19 tests/run) after these fixes. Next: cancellation-aware client waiting, explicit completion and verified Bash integration test. Automatic TUI/ACP activation still gated on native macOS.

### Async reservation guard — Windows / Debian verified

`PeerHandle` now holds an observation fixed across bounded retries, arms a watch before checking the gate, and reports waiting once. Cancellation during the wait and zero wait do not release other claims. A raced grant is settled before returning cancellation. `ReservationGuard` requires explicit settlement after the child and final observation. Ordinary release hints no longer require an OS node scan.

The real Bash/Git integration test holds the claim after the command exits, tests cancellation and immediate timeout, verifies the edit via the private Git checkpoint, wakes an overlapping waiter, rejects its stale request, and allows a fresh request. This exercises the library components in test builds, not automatic agent attachment.

`cargo test --offline --locked --all-targets`: 224 passed on Windows and 229 on Debian (3 ignored on each). Strict all-target Clippy passed on both, including the pinned fork in test builds. No helper process, service or production command changes. Remaining: native macOS crash and wait-set tests; platform isolation and private-resource checks; runtime ownership and full tool/undo integration; collaboration bus and RPC.

Final suite includes malformed membership/version rejection without replacing a live roster, and 64 queued control requests drained across multiple batches from one notification. `cargo fmt --all -- --check` and `git diff --check` passed. Native macOS verification command: `cargo test --locked --lib peer::` (not a cross-compile).

### Runtime integration — in progress

Moving the tested guard into TUI and ACP behind explicit `FREEHAND_PEERING=1` until all native gates pass. Never attach isolated/custom Harbor runners. Preserve the unpeered request shape. Next: production lifetime, cancellation and stale-result guard, Markdown transport, attribution, CLI/TUI.

### Production dispatch and note transport — compiling on Windows

Local TUI and ACP now opt into a shared worker per home before model dispatch. Requests freeze their peer observation through retries. The advisory schema latches on contact, and peer tails stay outside persistent input. Serial calls check `shared.md` before the next command. Added public bus + RPC ports to the worker, separate from claims, and versioned command intervals to snapshot records. Existing four worker tests passed with the ports open. Runtime/CLI, join and mixed ownership tests still required. Read `design/addendums.md`; including the note timing change and realtime drawer.

`coordinated_agents_and_cli` passed natively on Windows. Two real local agents exercised the late-join rejection, CLI list/context/diff, `shared.md` before a 500 ms second command, ignore-on-resume, single delivery and withdrawal, excerpt opt in/out, and exclusion of an undeclared peer-era change from restore actions. Windows iceoryx2 still prints cleanup diagnostics when temporary directories race thread exit. Next: drawer, mixed attribution and Undo reservations, resync, platform suites. Production IPC still explicitly gated.

### Drawer, attribution and restore gates

F1/F2/Self & Peer panes, F3 stable cycling, F4 search, lock grid, scrollbar, independent scrolling and drag resizing implemented; new TestBackend test passed. Mixed-session Git test now passes: B's evidence includes A's change in the same command window, excludes A's file and an editor save, keeps B's own file eligible and refuses it once A subsequently writes it. UI Undo (selective, turn and put-back) now takes a complete path reservation before entering Git. Full library tests: 112 Windows / 117 Debian. 80-column help snapshot found one excess row; adjusting layout. Debian test sync now uses an isolated runtime-test directory (older root included stale source files).

### Request lifetime and end-to-end CLI

The updated F4 terminal test and 80-column help layout passed. Added tests for prefix preservation, transcript isolation, opt-in excerpts, invalid and oversized notes, late join, API deltas, and an edited peer retiring between requests. The worker now retains bounded departure notices and joins on final shutdown. The two-session ACP subprocess test caught a Windows listener path-length limit. Shortening the event suffix fixed the reproducer; `list`, directed `say`, `context`, and `diff` passed with live ACP and a loopback model. Windows strict Clippy and the Debian suite passed. Verifying the complete Windows suite and long-home behavior next.

### Multi-process stress (in progress)

Moved to `tests/peer_stress/{main,model}.rs` as a separate Cargo integration target. The harness uses public agents and local WebSocket request capture, not private state or external model calls. Captures include all requests during bursts. The first twelve-process runs exposed identical-mtime note replacements (now compare bounded bytes) and a Windows middleware panic on concurrent startup (`InstanceStillAlive` during cleanup). The latter is a blocker. No Freehand commit or worktree phase until the gates pass. Added independent 503/no-replay and long-home wake-path regressions.

### Simultaneous joins and exits — local middleware checkout

The new integration target exposed startup and shutdown races that two sessions missed. The local fork now publishes the process ID only after owning the monitor lock, and rejects cleanup on a contradictory live monitor instead of panicking. Freehand retries registration when the pre-gate epoch changes or liveness is inconclusive. The last worker keeps its ports while retrying contested departures. Windows passed 500 node and 25 process-state cases. Ten consecutive 12/16-process runs passed on Windows and ten on Debian, including 20 intermediate drafts, four all-to-all intent rounds, disjoint holds, stale writer rejection, withdrawal and simultaneous departure. Next: Debian fork validation, additional churn and pressure tests and re-pin.

### Pinned concurrent startup fix

Fork node/process-state conformance passed on Debian (510+25) and Windows (500+25). Pushed `37b7a8a80de5a777158d7b67a60d6586e87b1ed0` to `zachgrayio/iceoryx2:main`, verified the remote SHA and pinned Cargo.toml and Cargo.lock to it. Expanded the stress test to 1,024-byte Unicode replacements, CLI queries of every participant, and all-to-all handoffs reaching loopback model input without echo. Four alternating 12/16-agent runs passed per platform. Against the pin, all-target tests passed (236 Windows, 241 Debian). Fixing a 503 fixture lint and making sure WSL uses the repository's Rust toolchain for strict Clippy. Next: exercise rollover with surviving sessions, lost evidence and max capacity.

### Rollover and capacity

Windows and Debian each passed four alternating 12/16-process runs with the pinned revision plus strict all-target Clippy. In each run half of the sessions reopened under their original session IDs. Their instance IDs changed, survivors saw no inherited handoffs, and new instances received the current survivor plans. At 16 agents a seventeenth was rejected. Next: protect Undo when a peer dies before closing a command, including after restart.

### Interrupted attribution

Reproduced two unsafe cases in focused tests before fixing them: an unfinished overlapping peer gave a clickable action, and a later unfinished peer allowed a previously prepared forced Undo. Inline and end-of-turn diffs now withhold exclusive actions on unresolved evidence; the restore preflight rechecks competing checkpoints for both selective and whole-turn Undo. Windows and Debian library suites passed, including identical-content deletes after peer exit and a Unix mode-only transition. Added a missing-object regression. Next: release benchmark and continued stress testing.

### Writer-only lifetime regression and performance

The first Windows release run missed the sub-millisecond median admission target. A fresh roster writer allocated a filesystem tag per transaction. More importantly, dropping the temporary `Writer` before its `EntryHandleMut` removed that tag too early; **all five** new fork regression variants left a dead writer slot registered. Blackboard writers have no independent named port resources. Their service registration already covers their producers and outlives the handle. The [fork fix](https://github.com/zachgrayio/iceoryx2/commit/9b6f480e4d8baa9cb4b437cc11633eaba6a3e692) relies on that registration instead of the short-lived writer tag. Other port types are unchanged.

Local checkout: Windows/Debian passed the Blackboard (520/535), writer (110/110) and node-death (185/195) filters (overlapping filters, not additive), the three process-kill lifetime cases and four alternating 12/16-agent stress runs each. Windows median round-trip admission with the local change was 0.194/0.304/0.512/0.982 ms at 1/2/4/8 sessions. Pushed to fork main, verified remote SHA and pinned Cargo. Rechecking against Git.

### Pinned verification and protocol audit

Debian all-targets (247 enabled tests) and four alternating 16/12-process runs passed against the Git revision. In a concurrent Windows build the three-sleep test took 1.008 s including process startup and save. Split it into a dispatch-order assertion in the main suite and the original 850 ms wall-clock limit in an isolated benchmark. Corrected request/response event IDs. A directed message to another peer now counts toward the sender's sequence without entering our inbox. Added nonblocking public-only RPC resynchronization on subscriber overflow and best-effort departure broadcasts. The new forced overflow test passed on Windows. Testing two-way communication between a real PTY and a separate ACP process next.

Outstanding release gate: native macOS WaitSet, process-kill and stress runs. Current host is Windows with WSL Debian, not macOS. No Freehand push authorized yet; ask before publishing even a temporary CI branch. The checked-in workflow runs the suite on native macOS only on pull_request or workflow_dispatch. Do not commit Freehand or begin worktrees before the user's gate. Automatic TUI/ACP remains opt-in FREEHAND_PEERING=1 until native validation. Additional platform checks: Unix datagram umask isolation is Linux-only, Windows virtual socket SetFileSecurityA warnings still present. No live Harbor A/B. design/addendums.md was already present as an untracked file from another session; preserve it.

### Interop, read path and release measurements (revision 9b6f480)

Both PTY + ACP and overflow tests passed on Windows and Debian WSL. Full suites then passed 243 and 249 tests, respectively, and strict Clippy + four more alternating 16/12-process runs passed on each. The isolated Windows concurrency timing check passed at 563 ms and classification at 33.8 µs. Peer reads now use best-effort queued phase changes, not synchronous acknowledgments. State publication, revocation and edit settlement remain acknowledged. Extended `tests/peer_stress` to exercise real Git command checkpoints and make one participant hold a reservation until **all** the others have read that exact path via Bash. First 16-process Windows run passed. Revalidate these last changes on both platforms.

Release benchmark: `cargo test --offline --locked --release --lib workspace_cost -- --ignored --nocapture`. Same-process ACP topology, one active session running Bash true, five warmups + 40 samples, 4.2 seconds idle CPU. Times in µs as p50/p95, memory in KiB (Windows shareable pages; Linux shared pages, process totals not IPC deltas). PeerState 4,840 bytes. Release executable sizes: Windows 35,537,408 bytes, Debian 47,148,592 bytes. Solo checkpoint p50 was below the unpeered control in this sample; this does not imply a speedup. At 8 sessions Windows median admission was just under 1 ms and p95 slightly above it.

| OS | Sessions | Enabled | Command | Checkpoint | Lock | Admit | Release | Notify | CPU % | Private | Shared |
|---|---:|---|---|---|---|---|---|---|---:|---:|---:|
| Windows | 1 | false | 32630.4/38973.2 | 12167.3/13694.5 | 164.1/216.7 | - | - | - | 0.000 | 2140 | 23220 |
| Windows | 1 | true | 33817.8/39777.8 | 11970.9/13425.0 | 178.8/213.6 | 214.4/247.7 | 207.0/281.5 | - | 0.000 | 4244 | 24584 |
| Windows | 2 | false | 33014.4/36628.0 | 11405.2/12623.8 | 175.0/212.1 | - | - | - | 0.000 | 3056 | 24492 |
| Windows | 2 | true | 32662.8/38294.3 | 11746.1/13238.7 | 178.6/196.8 | 308.1/356.8 | 214.0/255.3 | 434.7/439.6 | 0.371 | 6180 | 24776 |
| Windows | 4 | false | 31592.3/36668.6 | 11489.5/12452.0 | 163.5/180.4 | - | - | - | 0.000 | 3592 | 24496 |
| Windows | 4 | true | 32698.6/37402.6 | 11217.8/13125.3 | 174.6/188.8 | 508.4/521.9 | 231.4/259.4 | 867.9/910.2 | 0.372 | 9188 | 25352 |
| Windows | 8 | false | 32496.5/36621.7 | 11316.2/14865.9 | 172.8/202.7 | - | - | - | 0.000 | 3492 | 24508 |
| Windows | 8 | true | 34429.4/39484.8 | 11136.3/12729.3 | 188.6/224.1 | 967.3/1011.8 | 258.8/264.7 | 1714.2/1755.2 | 0.742 | 15176 | 27380 |
| Debian | 1 | false | 1937.6/2063.2 | 423.9/477.2 | 3.6/8.2 | - | - | - | 0.004 | 10744 | 2112 |
| Debian | 1 | true | 2120.1/2545.0 | 399.9/463.1 | 4.0/7.7 | 80.0/155.7 | 127.1/150.3 | - | 0.008 | 14128 | 2156 |
| Debian | 2 | false | 1857.8/2078.2 | 367.5/442.7 | 3.4/7.5 | - | - | - | 0.004 | 12996 | 2240 |
| Debian | 2 | true | 2123.4/2418.6 | 372.0/430.0 | 3.9/7.7 | 84.3/102.1 | 128.8/144.5 | 37.8/40.8 | 0.027 | 15768 | 2468 |
| Debian | 4 | false | 1919.6/2029.8 | 374.4/437.1 | 3.3/9.6 | - | - | - | 0.004 | 14360 | 2240 |
| Debian | 4 | true | 2374.3/2479.0 | 410.8/458.5 | 4.3/8.9 | 101.9/124.4 | 144.1/165.0 | 68.5/82.5 | 0.047 | 20180 | 2988 |
| Debian | 8 | false | 1912.4/2085.4 | 382.6/471.9 | 3.2/4.8 | - | - | - | 0.005 | 18632 | 2240 |
| Debian | 8 | true | 2737.2/3497.6 | 435.3/759.8 | 5.1/10.3 | 128.9/168.8 | 156.8/215.5 | 132.5/171.0 | 0.065 | 25856 | 4888 |

### Delta and backpressure audit

Stored API sessions now skip phase-only/reservation-only updates. Direct questions between model requests are kept in order across the bounded inbox rollover. The wait line identifies the blocking session, overlapping path and published action without granting access based on the cache. Detached sessions now close the existing watch receiver and wake the worker; retiring no longer needs a command queue slot. Focused Windows tests passed, including a test holding every private queue permit. Also signal departure explicitly after a non-final retirement. Re-run full suites and stress next.

Full verification before the next dispatch change: 246 Windows and 252 Debian tests passed, strict Clippy passed, plus four alternating 16/12-agent runs per platform. A stricter scenario then **failed** on Debian with three agents: one owner held a path until each reader finished a serial Bash call combining `cat` and a session-local Markdown write. The classifier incorrectly forced the readers to claim `.`. As required by §3.4, the AST now only controls local scheduling. Omitted/empty `editing` bypasses peer claims for an already peered request. Solo dispatch still takes the join barrier. Every serial command still checks `shared.md`; Git verification still runs for every wave. The owner now waits for every updated plan before releasing. Debian passed at 3, 12 and 16. CI now repeats the 16/12/16-process test after the full native suite.

### Windows timeouts and missed control hints

A Windows aggregate six-second wake test timed out under load, then passed in isolation. Replaced the ambiguous deadline with stage-specific checks. Require the actual waiter to observe both a cleared claim and the new generation in less than the sweep interval. Native Windows and Debian full suites then passed. A subsequent 16-process Windows run hit the 90-second supervisor deadline without per-agent diagnostics; the cause is unknown. Added per-child phase diagnostics; 16/12/16 then passed. Independently hardened control delivery: repeat the private hint (never enqueue a duplicate command), including on shutdown. A regression test deliberately omits both first notifications. All eight focused Windows worker tests passed. Stress now rejects unacknowledged shutdown as well as nonzero exits. Revalidate.

### Current verification — control retries and held-claim publication

- `cargo test --locked --offline --all-targets`: **247 passed on Windows, 253 on Debian WSL**. Five ignored timing benchmarks per platform, not functional skips. Strict all-target Clippy on both, formatting and `git diff --check` passed.
- The full suite used 12 processes. Seven additional stress runs per OS passed at 16, 12, 16, 13, 15, 14 and 11 participants. On this revision that is **16/16 runs**, 218 initial participants across both platforms, plus same-session restarts. The held-claim test requires all other agents to read and replace their own Markdown through serial Bash while the owner stays locked. No unconfirmed shutdown or 90-second deadline in these runs. This is not proof of the cause of the earlier Windows timeout.
- The Win32 cleanup diagnostic originates in the pinned middleware `iceoryx2-pal/posix/src/windows/stdio.rs::remove`: it tries `chmod` on a virtual socket name before falling back to `remove_uds`. Not an actual successful ACL check. No new fork change here.
- Remaining gate: native macOS transport, private wake, process-kill and stress verification. The local CI workflow includes the full suite and 16/12/16 repeats but has not run against this working tree. Need a Mac or approval to publish a temporary verification branch and dispatch CI. Do not treat a cross-build as a pass. Local implementation commit requested. No push, default activation or worktree implementation yet.
