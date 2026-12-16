# Spec & Implementation Plan: Git Worktrees & Mid-Session Worktree Migration

## 1. Overview & Relationship to Current Repo State

This specification defines first-class Git worktree support for `freehand_rust`, anchored to three recent developments in the repository:

1. **Cross-directory session discovery & management (commit `d38a8d3`):** `freehand sessions`, global `session::resolve` / `session::browse` (`src/session/discovery.rs`), the interactive TUI `/resume` browser with `Ctrl+A` (`src/bin/freehand/ui/browser.rs`), and cross-folder session switching (`src/bin/freehand/ui/commands.rs`) already exist. Sessions live flat under `$FREEHAND_HOME/sessions/<uuid>/` and bind to a workspace solely via `session.meta.cwd`.
2. **Embedded `git2` (`vendored-libgit2`) + object-tree checkpoints (`src/session/undo/embedded.rs`):** Command checkpoints already use `git2::Repository` + `git2::build::TreeUpdateBuilder` in-process for fast incremental tree updates, falling back to `shell::command("git")` for repo initialization and unsupported attributes/symlinks/filters.
3. **Always-on same-workdir peering (`design/concurrent_reads_and_peering.md`, implemented first):** Multiple sessions in the same folder coordinate automatically via pure `iceoryx2` shared memory under `$FREEHAND_HOME/peers/iox2/` (workspace `roster` Blackboard gate + per-session `PeerState` Blackboards + `shared.md`) and share `$FREEHAND_HOME/snapshots/<cwd-hash>/`. Worktree lifecycle operations directly consume the admission and durable attribution rules defined there.

Together, **peering** and **worktrees** form a two-tier multi-session model:

```mermaid
flowchart LR
    Solo["Solo Session (1 session in main repo)"] -->|"2nd session opens in same folder"| Peer["Automatic Same-Workdir Peering (soft coordination, shared snapshots, tail digest)"]
    Solo -->|"/worktree {branch} or freehand --worktree"| WT["Isolated Git Worktree (hard filesystem + index isolation, solo peer bus)"]
    Peer -->|"/worktree {branch} (graduate out of contention)"| WT
    WT -->|"/worktree finish (merge + return + remove)"| Solo
```

* **Peering** is the zero-friction default when two sessions share a directory (disjoint edits, concurrent reads, shared visibility).
* **Worktrees** provide **hard filesystem and Git-index isolation** — either upfront (`freehand --worktree <branch>`) or **mid-session (`/worktree <branch>`)**, carrying the session's uncommitted edits, chat history, and `/undo` checkpoints into the new worktree without invalidating them.

---

## 2. Goals & Non-Goals

### Goals
* **Mid-session `/worktree` migration without losing work or `/undo`:** If you already made edits in the main checkout and decide you want a worktree instead, `/worktree <branch>` creates the worktree, transfers your uncommitted edits via Git object trees (handling tracked edits, untracked files, deletions, binary files, and modes cleanly), migrates your `/undo` snapshot commits so pre-move checkpoints remain undoable, moves `session.meta.cwd` permanently, and cleanly restores the main checkout.
* **Peer-safe graduation:** When invoked from a peered session (see `design/concurrent_reads_and_peering.md` §§4.4–4.5), `/worktree` acquires a workspace lifecycle reservation, transfers **only edits with durable session-only attribution** (never reverting peer, shared, external, or unknown edits in `main`), persists the session move first, leaves the old peer group cleanly (auto-cleaning the remaining peer's ephemeral tail context), and reconciles actual peers in the destination worktree.
* **Zero-subprocess reads via `git2` + full-fidelity Git CLI mutations:** Mirror `src/session/undo/embedded.rs` — use embedded `git2` for discovery, status, worktree listing, blob/tree inspection, and snapshot object transfer, and `shell::command("git")` for `worktree add`, `merge`, and `worktree remove`.
* **First-class worktree visibility in `freehand sessions` & `/resume`:** Build on `d38a8d3` so running `/resume` or `freehand sessions` from the main repo surfaces sessions in linked worktrees of the same repository (tagged by branch) without requiring `Ctrl+A` / `--all`.
* **Safe merge-back and cleanup:** Mirror Python Freehand's `gitflow.py` safety rules — refuse to merge dirty worktrees, refuse to remove dirty worktrees or worktrees with active Freehand sessions (`session.lock` / live `iceoryx2` peer nodes).

### Non-Goals
* **Replacing Git's worktree semantics or managing remotes/PRs:** Pushing and PR creation remain normal Git/CLI actions (`bash`).
* **Auto-copying build caches (`target/`, `node_modules/`):** Git worktrees intentionally start with a clean working tree (users can configure `CARGO_TARGET_DIR` or repo setup scripts if desired).
* **Automatic rebase/conflict resolution during `/worktree merge`:** If a merge conflicts, abort cleanly (or leave it to the agent/user) rather than guessing resolutions.

---

## 3. On-Disk Layout & Naming

Managed worktrees live under `$FREEHAND_HOME/worktrees/` (aligned with Python Freehand's `~/.freehand/worktrees/` while disambiguating duplicate repo basenames and avoiding Windows `MAX_PATH` issues):

```text
$FREEHAND_HOME/
├── sessions/<uuid>/               # Flat session store (unchanged; cwd updated in session.json)
├── snapshots/
│   ├── <repo>-<main_hash16>/      # Private snapshot Git store for main checkout
│   └── <branch>-<wt_hash16>/      # Private snapshot Git store for linked worktree
├── peers/
│   └── iox2/                      # iceoryx2 shared-memory root (fh/<hash16>/{roster,s/<sid>,bus,wake,p/<sid>}; no claims.json)
└── worktrees/
    └── <repo_slug>-<main_hash8>/
        └── <branch_slug>/         # Linked Git worktree directory
```

**Path & branch slugging rules (cross-platform, Windows-safe):**
* `repo_slug`: sanitized basename of the **main** worktree root (`[^A-Za-z0-9_.-]` → `-`, max 32 chars) + `-` + first 8 hex chars of `sha256(resolved_main_worktree)`.
* `branch_slug`: branch name with `/` and unsafe Windows path chars (`<>:"|?*\\`) mapped to `-`, trimmed to 48 chars, rejecting Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`). If the directory already exists, append `-2`, `-3`, etc. (or fail cleanly if the branch already exists).
* **Default branch name:** If the user runs bare `/worktree` with no argument, auto-generate a clean name (e.g. `freehand/<short-session-id>` or slugified session title if set).

---

## 4. Hybrid `git2` + Git CLI Architecture (`src/workspace/worktree.rs`)

Following the exact pattern introduced in `src/session/undo/embedded.rs`, split operations cleanly between embedded `git2` (`vendored-libgit2`, already in `Cargo.toml`) and `shell::command("git")`:

| Operation | Backend | Why |
| --- | --- | --- |
| Detect Git repo, resolve main worktree vs linked worktree, read `HEAD` branch | **Embedded `git2`** (`Repository::discover`, `is_worktree`, `commondir`) | Sub-millisecond, zero subprocess spawn; called frequently by TUI footer, `/resume`, and `sessions`. |
| List all registered worktrees of a repo (for `sessions`, `/resume`, `/worktree list`) | **Embedded `git2`** (`Repository::worktrees()` + main root) | Instant in-process enumeration; avoids spawning `git worktree list` on every picker open. |
| Check branch existence / dirty status / per-file blob OIDs | **Embedded `git2`** (`find_branch`, `statuses`, `Tree` / `Odb`) | Shared directly with `undo/embedded.rs` and `peer/` diff attribution. |
| Copy snapshot commits/trees/blobs between old & new private snapshot repos | **Embedded `git2`** (`Odb` object transfer, with `git fetch --no-tags` fallback) | Keeps pre-move `/undo` history valid without touching the user's real `.git` repo. |
| Extract & materialize session-owned edits into new worktree | **Embedded `git2`** (`Tree` diff + blob reads from snapshot ODB) | Exact fidelity for tracked edits, untracked files, deletions, binary files, and file modes (no `git stash` / `git apply` fragility). |
| Create linked worktree (`git worktree add`) | **Git CLI** (`shell::command("git")`) | Respects user `worktreeConfig`, hooks, LFS/smudge filters, sparse-checkout, submodules, and Windows long paths (`libgit2`'s `Repository::worktree` lags Git CLI on these). |
| Merge branch into main worktree (`git merge --no-edit`) | **Git CLI** (`shell::command("git")`) | Full Git merge engine, hooks, rerere, and standard conflict reporting. |
| Remove clean worktree (`git worktree remove`) | **Git CLI** (`shell::command("git")`) | Cleanly prunes `.git/worktrees/<name>` metadata and enforces Git's own dirty-tree checks. |

All Git CLI calls run through `crate::shell::command("git")` (inheriting `CREATE_NO_WINDOW` + `JobObject` on Windows, `setsid` on Unix, `KillOnDrop`, and `-c core.fsmonitor=false`), on bounded timeouts.

---

## 5. Mid-Session `/worktree` Migration Protocol

### 5.1 End-to-End Flow

```mermaid
sequenceDiagram
    participant U as User / TUI (ui/commands.rs)
    participant P as Peer Bus (src/peer/)
    participant S as Old Snapshots (git2 ODB)
    participant G as Git CLI (worktree add)
    participant W as New Worktree + New Snapshots
    participant A as Session + Agent

    U->>U: Validate idle (no active turn), Git repo, branch name
    U->>P: Acquire workspace lifecycle reservation via Blackboard admission protocol
    U->>S: Capture fresh snapshot commit C_now via embedded.rs
    U->>S: Compute eligible transfer set from durable snapshots.json/journal attribution
    U->>G: git worktree add -b {branch} {target} [base]
    G-->>W: Clean linked worktree checked out at HEAD/base

    U->>W: Materialize transfer files from C_now tree into {target} (blobs, modes, deletes)
    U->>W: Migrate snapshots.json commits (old ODB -> new ODB) & seed new HEAD/index
    Note over W: Pre-move /undo checkpoints are now 100% valid in {target}

    U->>A: Update session.meta.cwd = {target}, save session.json atomically
    opt Restore eligible paths in source checkout (default unless --keep-main)
        U->>S: Recheck source versions & staged state; restore eligible paths via undo::restore (skip peer/shared/uncertain)
    end

    U->>A: Inherit workspace trust (set_trust) & push developer note into agent.notes
    U->>P: Release old reservation + leave old peer group (bye + drop Node); join {target} & reconcile actual peers
    U->>U: Refresh TUI header, @ file index, Context::discover
```

### 5.2 Step-by-Step Semantics & Invariants

#### Step 1: Preconditions
* Rejected during an active turn (standard slash-command guard; guarantees no running `bash` child or `Live` watcher owns handles in `old_cwd`).
* Current `session.meta.cwd` must be inside a Git repository (`git2::Repository::discover`).
* If already inside a managed linked worktree, `/worktree <new-branch>` branches off the current worktree's `HEAD` (creating a sibling worktree under the same `worktrees/<repo_slug>/` parent, never nesting worktrees inside worktrees).
* Validate `<branch>` with `git check-ref-format --branch` (or `git2::Branch::name_is_valid`), and ensure the branch does not already exist unless explicitly attaching (`--attach`).

#### Step 2: Reserve Source Workspace & Scope Eligible Edits
1. Acquire a logical workspace lifecycle reservation (`"."`) on `old_cwd` through the `iceoryx2` Blackboard admission protocol (`concurrent_reads_and_peering.md` §4.4) before mutating either checkout—not a one-time check that could race an incoming peer write.
2. Take a fresh snapshot commit `C_now` in `old_snapshots` using `embedded.rs` (`Snapshots::command_tree` / `commit`).
3. Reconstruct transfer and source-cleanup eligibility from **durable attribution evidence** in `snapshots.json` and the session journal (`concurrent_reads_and_peering.md` §4.5)—never inferring exclusive ownership from the volatile `peer_blobs` cache, a matching blob OID alone, a clean start, or the fact that a peer has since exited:
   * **Solo (never peered in this workspace, no competing/external/unknown evidence) & `main` clean at session start:**
     * Automatically move verified session-only changes (`HEAD..C_now`) into `<new_worktree>` and restore `old_cwd` to clean (`--keep-main` overrides to leave duplicates).
   * **Solo & `main` already had pre-session dirty WIP:**
     * Never silently revert pre-session user edits. Show a 1-step TUI prompt:
       1. `Move all WIP to worktree` (transfer `HEAD..C_now` + clean `main`; CLI: `--move-all`)
       2. `Copy & keep main` (transfer `HEAD..C_now`, leave `main` untouched; CLI: `--keep-main`)
       3. `Start clean at HEAD` (new worktree at `HEAD`, leave `main` untouched; CLI: `--clean`)
   * **Peered or post-peer session (any peer, shared, external, or unknown attribution evidence):**
     * Restrict automatic source cleanup strictly to paths with **verified session-only attribution** in `snapshots.json`/journal whose source version and staged state still match on recheck.
     * Never transfer or revert peer-only or external edits. For **shared** or **unknown** paths, preserve ambiguous changes (copy into `<new_worktree>` only when explicitly requested, never auto-revert in `main`, and surface a clear review warning).

#### Step 3: Materialize Edits & `.worktreeinclude` into the New Worktree via `git2` Object Trees
Instead of running `git stash push` / `git apply` (which fails on untracked files, binary patches, or partial hunks):
* For each path `p` in the transfer set:
  * **Added / Modified in `C_now`:** Read the exact blob bytes and `FileMode` (`100644` / `100755` / symlink) directly from `old_snapshots`'s `git2::Odb` and write atomically into `<new_worktree>/<p>` (creating parent directories as needed).
  * **Deleted in `C_now`:** Remove `<new_worktree>/<p>` if present in the fresh checkout.
* **`.worktreeinclude` (gitignored local configs):** If a `.worktreeinclude` file exists at the repo root (mirroring Claude Code / Codex), copy any matching existing gitignored files (e.g. `.env`, `.env.local`) from `old_cwd` into `<new_worktree>` without removing them from `old_cwd` (rejecting symlinks or path traversal outside `old_cwd`).
* **Why object trees win here:** Zero diff-parsing fragility, exact binary and permission preservation, sub-10ms execution for typical edits, and works identically on Windows and Unix.

#### Step 4: Preserve `/undo` History Across the Move
Look at `src/session/undo/mod.rs:126-137`:
* Each worktree has its own private snapshot store `$FREEHAND_HOME/snapshots/<name>-<sha256(resolved_cwd)[..16]>`, while the turn index `$FREEHAND_HOME/sessions/<id>/snapshots.json` lives inside the session directory.
* To keep every pre-move `/undo` checkpoint valid after `session.meta.cwd` moves to `<new_worktree>`:
  1. Initialize `new_snapshots` (`Snapshots::new` for `<new_worktree>`).
  2. Collect all commit SHAs referenced by `snapshots.json` (`entry.commit` and `entry.end`) plus any inline checkpoint `Restore { before, after }` SHAs referenced in the session journal.
  3. Transfer those commits and their reachable trees/blobs from `old_snapshots.git` into `new_snapshots.git` using an in-process `git2::Odb` BFS object copy (copying missing `Commit` → `Tree` → `Blob` raw objects into `new_odb.write(kind, data)`, falling back to `git fetch --no-tags <old_git> <shas>` if `old_snapshots` uses unsupported extensions).
  4. Point `new_snapshots.git`'s `HEAD` and private index to the new worktree's materialized state (running `embedded.rs`'s `prepare_tree` / `TreeUpdateBuilder` once so subsequent turns stay on the fast path!).
  5. Keep `snapshots.json` intact — every pre-move `/undo` checkpoint now resolves its Git objects inside `new_snapshots.git` and restores cleanly inside `<new_worktree>`!

```mermaid
flowchart LR
    subgraph OLD["Old Worktree (main)"]
        OS["old_snapshots.git (commits C0 -> C1 -> C2)"]
    end
    subgraph SESS["$FREEHAND_HOME/sessions/{id}/"]
        SJ["session.json (cwd: main -> wt)"]
        SNAP["snapshots.json (refs C0, C1, C2)"]
    end
    subgraph NEW["New Worktree (wt)"]
        NS["new_snapshots.git (copied C0, C1, C2 + new HEAD)"]
        WT["Working files (C2 edits applied)"]
    end

    OS -->|"git2 ODB copy (commits + trees + blobs)"| NS
    OS -->|"materialize changed blobs from C2"| WT
    SNAP -.->|"all pre-move SHAs still resolve"| NS
```

*(Note: we deliberately do **not** move objects into `<session>/snapshots.git` unless needed, because keeping them in the new worktree's shared `$FREEHAND_HOME/snapshots/<wt-hash>` preserves compatibility with `concurrent_reads_and_peering.md` if a second session ever opens inside that same worktree later!)*

#### Step 5: Clean Up Main Checkout (Default, Safe, Opt-Out via `--keep-main`)
* Unless `--keep-main` is passed, restore only the transferred paths in `old_cwd` back to their pre-session state (`HEAD` or `entries.first().commit`) using `undo::restore`'s verified restore planner:
  * If a path in `old_cwd` still matches `C_now`, restore it cleanly (or delete newly added untracked files that were moved to `<new_worktree>`).
  * If a path changed unexpectedly in `old_cwd` during the migration (e.g. IDE save or peer edit), **refuse to overwrite that path**, keep the copy in `<new_worktree>`, and display a clear warning.
* **Atomicity / failure safety:** `old_cwd` is **never** restored until `<new_worktree>` is created, all edits are materialized, `new_snapshots.git` has all migrated commits, and `session.json` is saved. If any earlier step fails, the partial worktree directory is removed (`git worktree remove --force <target>`) and `old_cwd` + `session.json` remain completely untouched!

#### Step 6: Session Metadata, Trust, Model Notification & TUI Refresh
1. **Persist `session.meta.cwd`:** Update `session.meta.cwd = new_worktree` and call `session.save().await?` (using `storage::atomic`).
2. **Inherit project trust:** `workspace::set_trust(&home, &new_worktree, self.trusted)` so the user isn't re-prompted for trust on a worktree they just asked Freehand to create from a repo they already decided on.
3. **Inform the model:** Push a harness developer note into `agent.notes`:
   ```text
   [harness] workspace moved to Git worktree <new_worktree> (branch <branch>, from <old_cwd>). Previous uncommitted edits and undo history moved with this session; run commands relative to the new working directory.
   ```
4. **Refresh live TUI state:** Reuse the cross-folder refresh path already proven in `src/bin/freehand/ui/commands.rs:263-282` (`Context::discover`, `self.project`, `self.prompt.commands`, `self.prompt.files` re-index, header/footer branch badge).
5. **Peer bus transition (alignment with `concurrent_reads_and_peering.md` §§4.2–4.5):**
   * Switch peer membership **only after** `session.json` persistence and source verification succeed.
   * On `old_cwd`'s peer group: complete/release the workspace lifecycle reservation (publishing updated `edit_generation` for any restored source paths), publish `note` + `bye` (`"Moved to worktree <branch> at <new_worktree>"`), update `roster`, and drop the old `iceoryx2` `Node` (triggering `EVENT_PEER_LEFT`). Remaining peers in `old_cwd` clear this session's live context per §4.6.
   * On `<new_worktree>`'s peer group: create a fresh `iceoryx2` `Node` under `fh/<wt-hash16>/<session_id>` and **reconcile actual live peers** in `<new_worktree>` via the join protocol rather than assuming the destination is solo (e.g., when attaching to an existing worktree or returning to `main`).

### 5.3 Handling Already-Committed vs. Pre-Session Dirty Main Checkouts
* **Case A — Main checkout was clean at session start (solo, no competing evidence); agent made edits:** Moves verified session-only edits (`HEAD..C_now`) automatically and cleans `main` via verified `undo::restore` so `/worktree merge` works cleanly later.
* **Case B — Main checkout already had pre-session uncommitted edits (solo):** Prompts once in TUI (`Move all WIP` / `Copy & keep main` / `Start clean at HEAD`, or `--move-all` / `--keep-main` / `--clean` in CLI) — never silently reverts pre-session user WIP.
* **Case C — Peered or post-peer session:** Reconstructs eligible paths from durable attribution evidence in `snapshots.json`/journal (never auto-reverting peer, shared, external, or unknown edits in `main`, even after a peer has exited).

---

## 6. Full Worktree Lifecycle & Cross-Worktree Discovery

### 6.1 CLI Surface (`src/bin/freehand/main.rs`, `src/bin/freehand/worktrees.rs`)

1. **Launch directly into a new worktree:**
   * `freehand --worktree [BRANCH] [--base <REF>]`
   * Creates the linked worktree before opening the session, inherits repo trust, and starts the TUI (or ACP) with `cwd = <new_worktree>`.
   * Reject combining `--worktree` with `-c`/`--continue` or `--resume` at launch (use `/worktree` inside a resumed session if migrating an existing session).
2. **Worktree management subcommand (`freehand worktree ...`):**
   * `freehand worktree [list]` *(default)* — List repo worktrees (branch, path, clean/dirty, active Freehand session count/IDs).
   * `freehand worktree add <branch> [--base <ref>]` — Create a managed worktree without starting TUI and print its path.
   * `freehand worktree merge [branch-or-path]` — Merge a linked worktree's branch into the main worktree's checked-out branch. Acquires lifecycle reservations through the `iceoryx2` admission protocol (in stable `hash16` workspace order when reserving both workspaces; releases partial reservations before retrying). Refused if:
     * Linked worktree has uncommitted changes (`"Commit worktree changes first"`).
     * Main worktree is dirty or a competing Blackboard reservation cannot be cleared (`"Main worktree has uncommitted changes or an active editing session"`).
     * Linked worktree is detached HEAD.
   * `freehand worktree rm <branch-or-path> [--delete-branch]` — Remove a linked worktree after acquiring a lifecycle reservation on the target worktree. Refused if:
     * It is the main worktree or current working directory.
     * It has uncommitted changes (never `--force` silently).
     * Any live Freehand session (TUI or ACP) is active in it (checked via `session.lock` across sessions with `cwd == target` + live `iceoryx2` nodes matching `fh/<wt-hash16>/*` via `Node::list`).
   * `freehand worktree finish <branch-or-path> [--delete-branch]` — Non-interactive merge + clean worktree removal + optional safe branch deletion (`git branch -d`), holding lifecycle reservations in stable workspace order across the merge and removal. Refuses if dirty or if any other live Freehand session is active in the worktree or holds conflicting reservations in `main`.

### 6.2 TUI Slash Commands (`src/bin/freehand/ui/commands.rs`, `ui/prompt.rs`)
* `/worktree [branch] [--base <ref>] [--move-all|--keep-main|--clean]` — Create worktree and permanently migrate the active session (§5).
* `/worktree list` — Show all worktrees of this repo, their branch, dirty state, and active/recent sessions.
* `/worktree merge` — Merge current linked worktree's branch into the main checkout (runs the same safety checks as CLI; prints merge summary).
* `/worktree rm [name] [--delete-branch]` — Remove a clean, inactive linked worktree (refuses if removing the current active worktree; use `/worktree finish` to return to main and remove).
* `/worktree finish [--delete-branch]` — End-to-end return workflow: merge current linked worktree's branch into `main`, move the session cleanly back to `main`, remove the linked worktree, and optionally delete the merged branch (§6.2.1).

#### 6.2.1 `/worktree finish [--delete-branch]` Transactional Protocol

```mermaid
sequenceDiagram
    participant U as TUI Session (in linked wt)
    participant P as Peer Buses (wt & main)
    participant G as Git CLI (in main)
    participant S as Snapshots (git2 ODB)
    participant A as Session + Agent

    U->>U: Precheck: idle, is_linked, named branch, wt clean, main clean
    U->>P: Acquire Blackboard lifecycle reservations (wt & main, stable hash16 order; release partial on retry)
    U->>G: git merge --no-ff --no-edit {branch} (in main)
    alt Merge conflict
        U->>G: git merge --abort (in main)
        U->>P: Release lifecycle reservations
        U-->>U: Return error; main, wt, and session unchanged
    else Merge succeeded
        U->>S: Copy wt snapshots.json commits into main_snapshots.git & seed post-merge HEAD/index
        U->>A: Set session.meta.cwd = main, save session.json atomically, add agent.notes
        U->>P: Leave wt peer group (bye + drop Node); join main, reconcile actual peers & publish merge edited + new generation
        U->>U: Refresh TUI header (clear wt badge), @ file index, Context::discover
        Note over U: Session & watchers no longer hold handles inside wt (Windows-safe)
        U->>G: git worktree remove -- {old_wt} (in main)
        opt --delete-branch (only if worktree remove succeeded)
            U->>G: git branch -d {branch} (safe merged-only delete)
        end
    end
```

**Exact invariants:**
1. **All preconditions & lifecycle reservations run before mutating anything:** Must be idle, inside a linked worktree on a named branch different from `main`'s branch, both linked worktree and `main` must have zero uncommitted tracked/untracked edits (or no tracked/staged changes per `gitflow.py`), no *other* live Freehand session (TUI or ACP) may be active in `<old_wt>`, and lifecycle reservations on `<old_wt>` and `main` are acquired through the `iceoryx2` Blackboard admission protocol in **stable `hash16` workspace order** (if acquiring the second reservation blocks or fails, release the first reservation before retrying so two concurrent finishes/merges can never deadlock).
2. **Merge first with atomic abort on conflict:** `git merge --no-ff --no-edit <branch>` runs in `main`. On conflict, `git merge --abort` restores `main` cleanly, releases both lifecycle reservations, and nothing else runs.
3. **Move session back to `main` *before* removing `<old_wt>` (Windows handle safety):**
   * Copy any session-referenced commits in `snapshots.json` from `wt_snapshots.git` into `main_snapshots.git` via `git2::Odb` (and advance `main_snapshots.git` `HEAD`/index to the post-merge state) so pre-finish `/undo` references stay intact and `embedded.rs` stays on its fast path.
   * Update `session.meta.cwd = main`, save `session.json` atomically, inject a developer note (`"[harness] merged branch <branch> into <main_branch>, moved workspace back to <main>."`), and refresh TUI state (`self.project`, `@` files, `Context::discover`, remove `wt:` badge).
   * Drop the old worktree's `iceoryx2` `Node` (`fh/<wt-hash16>/<id>`), create a `Node` on `main`'s peer group (`fh/<main-hash16>/<id>`), **reconcile actual live peers in `main`**, bump `edit_generation` on completion of the `main` reservation, and publish an `edited` event for the merge commit so any idle peer already open in `main` immediately knows `main` advanced (and attributes the merge properly!).
4. **Remove the unpinned worktree:** Run `git worktree remove -- <old_wt>` from `main`.
   * *Partial-failure rule:* If an external shell or Windows antivirus still holds a handle inside `<old_wt>` causing `git worktree remove` to fail, **do not roll back the merge or session move**. Report clearly: `"Merged <branch> into <main_branch> and moved session back to <main>; could not remove <old_wt> (in use). Run /worktree rm <branch> after closing handles."`
5. **Safe branch deletion:** Only when `--delete-branch` (or `-d`) is passed *and* `git worktree remove` succeeded, run `git branch -d <branch>` (lowercase `-d`, never `-D`). `iceoryx2` automatically reclaims the removed worktree's shared-memory services once the last node/reader detaches.

### 6.3 Cross-Worktree Session Discovery (Extending Commit `d38a8d3`)
Commit `d38a8d3` already gave us `session::browse(home, Option<&Path>)`, `session::resolve(home, prefix)`, `freehand sessions [--all]`, and `ui/browser.rs` (`Ctrl+A` toggles folder vs. all folders).

Extend `src/session/discovery.rs` so Git-repo sessions never "disappear" when moved into `~/.freehand/worktrees/`:

```mermaid
flowchart LR
    CWD["Current cwd (/repo)"] --> G2["git2: enumerate repo worktrees"]
    G2 --> SET["Worktree set: {/repo, ~/.freehand/worktrees/repo-a1b2/feat-x, ...}"]
    SET --> B["session::browse_repo(home, set)"]
    B --> UI["freehand --resume, /resume, and freehand sessions (main + linked worktrees tagged [feat-x])"]
    UI -->|"Ctrl+A / --all"| ALL["Every unrelated folder"]
```

* **Default scope in a Git repo (`freehand --resume`, TUI `/resume`, and `freehand sessions`):** Opening the interactive chooser (`freehand --resume` at launch or `/resume` in TUI) or running `freehand sessions` immediately shows sessions from **any registered worktree of the current Git repository** (computed in <1 ms via `git2`), tagging non-current worktrees with `[branch]` in the chooser row! Selecting a `[branch]` session switches straight into that worktree.
* **`-c` / `--continue`:** Stays strictly scoped to the exact current `cwd` (predictable CLI behavior: running `freehand -c` in main continues main's latest session; running `freehand -c` inside a worktree continues that worktree's latest session).
* **`freehand --resume <id>`:** Already global via `session::resolve` (commit `d38a8d3`), so resuming any worktree session by ID works from anywhere and switches into that worktree automatically.
* **Deleted worktree handling:** If a user manually ran `git worktree remove` outside Freehand, `sessions::resume` (`src/bin/freehand/sessions.rs:74`) already reports `"Session folder unavailable: <path>"`; `ui/browser.rs` can dim/tag missing-folder sessions (`[missing]`) so users can still `/export` or `Ctrl+D` trash them.

### 6.4 TUI Status & Footer Polish
* Display the active branch name in the header/footer when inside a linked worktree (e.g. `repo · wt: feat/auth`, computed in-process via `git2`, zero subprocess overhead).
* Keep `src/shell/monitor/mod.rs` (CPU/RAM live meters from `d38a8d3`) unchanged — because `bash` runs in the updated `session.meta.cwd`, subprocess tracking works identically inside worktrees.

---

## 7. Alignment with `design/concurrent_reads_and_peering.md` & Shared `git2` Core

Both specs depend on fast, in-process Git primitives. Factor a small shared `git2` helper layer (e.g. `src/workspace/git.rs` or shared `crate::git` module consumed by `undo/embedded.rs`, `workspace/worktree.rs`, and `peer/`) so we never duplicate Git logic or spawn redundant `git` subprocesses:

| Shared Primitive (`git2`) | Used by `undo/embedded.rs` | Used by `design/worktree.md` | Used by `design/concurrent_reads_and_peering.md` |
| --- | --- | --- | --- |
| `resolved(path)` & `ignores_case(dir)` | Snapshot repo keying & index case checks | Worktree keying & path matching | Peer bus `<cwd-hash>` keying & claim path normalization |
| Repo & linked-worktree discovery (`main_worktree`, `list_worktrees`, `current_branch`) | Subfolder/worktree index handling | `/worktree`, `--worktree`, `/resume` repo-wide grouping | Knowing whether two sessions share the same worktree vs. sibling worktrees |
| `Odb` blob/tree lookup & `TreeUpdateBuilder` | Sub-10ms command checkpoints | Snapshot ODB object migration & edit materialization | In-process `(oid, mode)` tree comparison for durable attribution & `/undo` eligibility |
| Private snapshot lock + `snapshots.json` | Turn/command checkpoints | Atomic migration of turn checkpoints & durable attribution across worktrees | Persisting durable attribution evidence and broadcasting `(before, after, files)` SHAs after `live.finish()` |

**Key safety interaction between `/worktree` and Peering:**
* **Same worktree** = same `resolved_cwd` = **shared** `iceoryx2` peer group (`fh/<hash16>/*`) & **shared** snapshot repo (automatic peering active).
* **Linked worktree** = distinct `resolved_cwd` = **distinct** `iceoryx2` peer group & **distinct** snapshot repo (sibling worktrees never share a peer channel).
* **`/worktree` migration, merge, finish, and rm** acquire workspace lifecycle reservations directly through the `iceoryx2` Blackboard admission protocol (`fh/<hash16>/roster` + `fh/<hash16>/s/<sid>`, in stable `hash16` order when reserving two workspaces; release partial reservations before retrying)—never a racy one-time check or obsolete `claims.json` read!

---

## 8. Phased Implementation Plan

Implement after `design/concurrent_reads_and_peering.md` so peering admission (Blackboard reservations) and durable attribution (`snapshots.json`/journal) are already live from day one.

### Phase 1: Shared `git2` Repo/Worktree Layer + Repo-Wide Session Discovery
**Goal:** Zero-subprocess worktree inspection and showing linked-worktree sessions in `/resume` & `freehand sessions`.

| File | Changes |
| --- | --- |
| `src/workspace/worktree.rs` | New module: `git2`-based `Info` (`root`, `main`, `branch`, `is_linked`), `list_worktrees(cwd)`, `is_clean(cwd)`, branch validation, and safe slugged path builder under `$FREEHAND_HOME/worktrees/`. |
| `src/session/discovery.rs` | Add `browse_paths(home, &[PathBuf])` so Git repos can list sessions across all registered worktrees of the same repository while keeping `-c` exact-`cwd`. |
| `src/bin/freehand/sessions.rs`, `src/bin/freehand/ui/browser.rs` | Tag linked-worktree sessions with `[branch]` in default list and `/resume` browser; keep `Ctrl+A` / `--all` for all unrelated folders. |

**Tests:**
* Unit tests with real temp Git repos + linked worktrees verifying `Info`, `list_worktrees`, Windows path slugging/reserved names, and `browse_paths` grouping.

---

### Phase 2: Snapshot ODB Migration & Object-Tree Edit Transfer (`undo/embedded.rs`)
**Goal:** Reliable, fast, binary-safe edit transfer and `/undo` preservation across worktrees using `git2` object trees.

| File | Changes |
| --- | --- |
| `src/session/undo/embedded.rs` | Expose `git2::Odb` commit/tree/blob transfer (`migrate_commits(from_git, to_git, &[String])` with `git fetch` fallback) and `materialize_diff(from_git, base_tree, target_tree, paths, dest_dir)` for writing added/modified blobs + modes and removing deleted files. |
| `src/session/undo/mod.rs` | Add `Snapshots::migrate_session(&self, dest_root: &Path, scope: TransferScope) -> Result<MigrationReport>` coordinating snapshot capture, object copy, target materialization, target `HEAD`/index init, and verified rollback of transferred files in `old_cwd`. |

**Tests:**
* Integration tests verifying tracked edits, untracked files, binary files, executable modes, and deletions transfer cleanly to a linked worktree.
* `/undo` continuity test: run 2 edits in main → migrate to worktree → run `/undo` on edit #2 and edit #1 inside the new worktree → both restore cleanly and put-back works.
* External-edit safety test: if a file in `old_cwd` changes concurrently during migration, `old_cwd` is not overwritten and a warning is returned.
* Failure-atomicity test: simulated failure before `session.save()` leaves `old_cwd` and `session.json` untouched and cleans up the partial worktree.

---

### Phase 3: `/worktree` Slash Command, `--worktree` Launch Flag & Lifecycle Commands
**Goal:** Complete interactive and CLI worktree workflow.

| File | Changes |
| --- | --- |
| `src/workspace/worktree.rs` | Implement Git CLI operations via `shell::command("git")`: `create(...)`, `merge_back(...)`, `remove(...)`, `delete_branch(...)` (`-d`), and `finish(...)` orchestrator with dirty-tree and active-session-lock guards. |
| `src/bin/freehand/worktrees.rs`, `src/bin/freehand/main.rs` | Add `--worktree [BRANCH]` (+ `--base`) launch option and `freehand worktree [list|add|merge|rm|finish]` subcommands. |
| `src/bin/freehand/ui/commands.rs`, `ui/prompt.rs`, `ui/view/footer.rs` | Add `/worktree` slash command (migrate, `list`, `merge`, `rm`, `finish`), inherit project trust (`workspace::set_trust`), inject `agent.notes` move/merge notices, refresh `@` files / `Context::discover` / header, and show `wt: <branch>` badge in the footer. |

**Tests:**
* End-to-end TUI/session tests for `/worktree <branch>` mid-session move, `freehand --worktree <branch>` fresh launch, `/worktree merge` (clean merge + conflict abort + dirty refusal), `/worktree rm` (refuses dirty or active `session.lock`), and `/worktree finish [--delete-branch]` (full merge → session return to `main` → worktree removal → optional `-d` branch delete, plus Windows-style partial-failure test when `<old_wt>` cannot be removed).

---

### Phase 4: Peering & Lifecycle Reservation Verification
**Goal:** Verify end-to-end worktree graduation, merge, and removal under active and post-exit peering (using the Blackboard admission and durable attribution rules from `design/concurrent_reads_and_peering.md` §§4.4–4.5).

| File | Changes |
| --- | --- |
| `src/session/undo/mod.rs`, `src/peer/mod.rs` | Scope peered and post-peer migration transfer/cleanup strictly to durable session-only attribution in `snapshots.json`/journal (never inferring exclusive ownership from `peer_blobs` or peer departure), persist `session.json` before switching membership, release old reservation + drop old `Node`, and reconcile actual destination peers on join. |
| `src/workspace/worktree.rs` | Acquire `iceoryx2` Blackboard lifecycle reservations before `migrate`, `merge_back`, `finish`, and `remove` (in stable `hash16` workspace order when reserving two workspaces, releasing partial reservations before retrying); verify live TUI + ACP `Node::list` membership before `remove`. |

**Tests:**
* Two-session graduation & post-exit test: Session A edits `a.txt` and Session B edits `b.txt` in main → Session B runs `/worktree feat-b` (both while A is active AND in a second test after A has exited) → `b.txt` moves to worktree and is restored in main, `a.txt` stays untouched in main (never auto-reverted even after A exited), and ambiguous/shared files are preserved with a warning.
* Two-workspace reservation order test: concurrent `/worktree merge` / `/worktree finish` and peer edits on `main` never deadlock (partial reservations released before retry) and ACP sessions in `main` or `<wt>` block conflicting merges/removals cleanly.
* Return-to-peer test: running `/worktree finish` while an idle peer session is already open in `main` reconciles `main`'s actual peers (does not assume solo!), bumps `main`'s `edit_generation`, and broadcasts the merge commit so the peer in `main` attributes the merge cleanly.

---

## 9. Locked Design Decisions

1. **Edit transfer & `main` cleanup:**
   * Solo (never peered, no competing/external/unknown evidence) + `main` clean at `turn[0].start` → **automatically move verified session-only edits and clean `main`** (verified via `undo::restore`, keeping `main` ready for `/worktree merge`).
   * Solo + pre-session dirty WIP in `main` → **never silently revert**; 1-step TUI confirmation (`Move all WIP` / `Copy & keep main` / `Start clean at HEAD`) or CLI flags (`--move-all` / `--keep-main` / `--clean`).
   * Peered or post-peer → **reconstruct eligible paths strictly from durable attribution in `snapshots.json`/journal** (never inferring exclusive ownership from volatile `peer_blobs`, a matching blob alone, or peer departure; peer, shared, external, and unknown edits are never auto-reverted in `main`).
   * Honor optional repo-root **`.worktreeinclude`** to copy gitignored local config files (e.g. `.env`) into new worktrees.
2. **Lifecycle reservations & ACP safety:** `migrate`, `merge`, `finish`, and `rm` acquire logical workspace reservations through the `iceoryx2` Blackboard admission protocol (in stable `hash16` workspace order when reserving two workspaces, releasing partial reservations before retrying) and check both TUI and ACP membership via `Node::list`. Peer membership switches only after `session.json` persists, and always reconciles actual destination peers instead of assuming the destination is solo.
3. **Repo-wide session discovery:** `freehand --resume` (bare launch chooser), TUI `/resume`, and `freehand sessions` inside a Git repo immediately include sibling worktrees of the same repository tagged `[branch]` (via `git2`), while `-c`/`--continue` and ACP `session/load` remain strictly exact-`cwd` and `Ctrl+A`/`--all` stays global.
4. **Complete lifecycle shipped together:** Build explicit `/worktree merge` and `/worktree rm` primitives **and** the `/worktree finish [--delete-branch]` (plus `freehand worktree finish`) orchestrator, moving the session back to `main` *before* removing the worktree for Windows handle safety and publishing the merge to `main`'s peer group.
