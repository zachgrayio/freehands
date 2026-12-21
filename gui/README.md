# Native Freehands workspace

From the repository root, install the [usual prerequisites](../README.md), plus a working Python 3 for Stylo's build script. On Windows, if `python.exe` is a Store alias, set `$env:PYTHON3 = (uv python find)` in PowerShell or set `PYTHON3` to a Python executable path.

```sh
cargo run --locked -- --gui
cargo run --locked -- --gui --resume
cargo install --locked --path .
```

Start `freehands --gui` from any folder. The window shows a global workspace chooser and starts no agent until you select a session or start a new one. Use `--gui -c` for the latest session here or `--gui --resume ID` to open a specific session. Plain `freehands` still opens the terminal. Use `cargo build --locked --no-default-features` for a terminal-only binary without the graphics stack.

**This is a live agent, not the renderer demo.** It uses your existing Freehands profile and account, including folder trust, keys, and history. Tools run as your user without confirmation or sandboxing. Closing the window requests cancellation, not background execution.

## Desktop icons

Windows builds embed the FH² icon in `freehands.exe`. On Linux and macOS, run `cargo build --locked --release` and then `sh icons/install.sh` from the repository root. On Linux this installs or replaces `~/.local/bin/freehands` and adds a per-user desktop entry. On macOS it creates or updates `~/Applications/Freehands.app`. Both launch with `--gui`.

Run `uv run --with pillow icons/render.py` to regenerate the icons from `icons/mark.rs` using the GUI terminal’s font renderer. The checked-in capture uses Windows’ Segoe UI Symbol fallback for Braille. Other systems may select a different fallback.

## Navigation

- **Workspaces** groups all saved sessions by full working directory, including folders with the same name. The list includes the launch directory and existing configured project roots. Open sessions appear immediately. Changes saved outside this window are checked every 10 seconds. Click a folder to collapse or expand it. The preview shows the first five sessions plus all open sessions. **Show more** reveals the rest.
- **New session** starts an agent in the folder above it. Selecting a saved session resumes it or focuses its existing agent. Switching leaves other agents and drafts running in this window. A colored stripe marks the selected session, independent of hover or agent activity. Only the selected session receives chat input.
- **New worktree** creates a managed Git checkout from the workspace’s HEAD and starts a session there. Enter a new branch name or leave it blank to generate one. The checkout has its own path in the sidebar. Stopping an agent does not remove its worktree.
- **Right-click a workspace name** to create a session or worktree. For an empty managed worktree, choose **Remove worktree…** to review its commits and confirm removal without opening a session.
- **Delete session…** moves the history to trash. After the last saved session in a managed worktree is deleted, Freehands offers to remove the checkout, unless the GUI launched inside it. The prompt compares commits against local `main` (or the primary checkout's branch if there is no `main`). **Keep worktree** leaves all files in place. **Remove worktree** is like `/worktree rm <branch>` from the primary checkout: it retains the branch and commits but removes the directory, including ignored files. Freehands refuses removal for dirty or busy worktrees. To merge first, keep the worktree and use `/worktree merge <branch>`.
- **Right-click a session** for **Rename session…**, **Start session** or **End session**. You can also use `/rename New title` in chat. If the agent is busy, a sidebar rename waits until it is idle. Ending a session cancels the active turn and releases the session. Saved history remains; unsent drafts do not survive stopping. Closing the window stops all agents it owns.
- **Start session** resumes a saved chat and waits for your next message. A green dot marks each open session in this window, whether idle or working. Each folder with active sessions shows its own count, even when collapsed. **Elsewhere** means a peer advertises that session outside this window; stop it where it was started.
- Click **Elsewhere** to retry a session whose previous owner may have exited. A peer listing is a hint. An active session lock prevents a second writer.
- **Find in chat** sends F4. Press F6 in the TUI to open context settings. The sidebar toggle is at the left of the toolbar. Click the chat to return keyboard focus.
- The appearance menu and `/theme NAME` share the existing saved `theme` setting. New profiles default to **Phosphor**. Choose `light`, `dark`, `midnight`, `dracula`, `phosphor`, `slate`, `paper` or `grove`. The sidebar uses proportional Geist. Palette colors correspond, but GUI effects and native controls are not part of terminal output.

- **Appearance → Grid font** changes the current window. Set `FREEHANDS_GUI_FONT` to `JetBrains Mono` (default), `IBM Plex Mono`, or `System mono` to choose the startup font. The GUI positions all glyphs by Ratatui cell, including the font’s box-drawing characters.

## Session tabs

**Chat** is the regular Ratatui session. Change lists show the first three files, or all files if there are fewer. **Show N more** reveals the rest. **Show fewer files** returns to the three-file preview. In both the terminal and GUI, press ↑ on the first line of the draft to select the latest message. Use ↑/↓ to move between messages, Enter to copy, or Esc to return to the draft. Alt+↑ recalls queued input into an empty prompt.

 **Peers** counts other agents, not you. The page shows your session separately alongside the public status, reservations and latest message of each peer. Reading a roster does not register another agent.

- **Context** shows the local prompt prefix and saved `transcript.json` items. Select an item and choose **Delete item**, then confirm. This also removes the other half of a tool call/result pair. The agent must be idle. The chat journal and diagnostic records do not change. Server-managed history has no editable transcript. In the standalone terminal, `/context` opens this same browser and `/context path` prints the file location. F6 still controls context limits.
- **Outbox** is read-only. It displays each agent’s last published `outbox.md` from the peer bus. It has no draft, save or send action. Switching sessions never republishes an old plan.
- **Code** opens the agent’s live notebook in persistent code modes, including OCaml and Starlark. Click a cell heading to fold it. **Environment** (F7) toggles the current bindings; click the filter to search. **History** (F6) shows saved operations across runtimes, including failed evaluations, stack checks and pops. Restarting a session never replays code or restores bindings.
  - Tab accepts the first local completion. OCaml and Starlark check drafts up to 32 KiB locally after a short pause and underline syntax errors without running the draft. A plugin that declares `diagnostics` also receives drafts for checking. Type checking happens when you run the cell.
  - Enter a phrase ending in `;;`. Enter adds a line. Ctrl+Enter or **Run cell** submits it when the agent is idle. Code runs as your user, not in a sandbox.
  - **Pop** restores the bindings from before the last successful evaluation. It does not undo file writes, processes or mutations of existing objects. Failed evaluations do not advance the cell number.
- **Edits** shows recorded file changes and saved patches by user turn. Use **Show turn in chat** to jump back when the agent is idle.
- **Trace** combines journal entries with diagnostic events, including provider usage, timings and errors. Events with the same second-resolution timestamp do not have a guaranteed ordering across files. This is not a network packet capture.

The same views open in the terminal with `/peers` (or `/outbox`), `/context`, `/code` (also `/ocaml`), `/edits`, `/trace` and `/processes`. Drag to copy text in either pane. In record views, Ctrl+C copies the unwrapped command or detail. F2 toggles the full JSON record in Context and Trace when available.

Click a row or use ↑/↓. Use the wheel or PgUp/PgDn for details. F5 reloads a page. Esc returns to chat.

**Subprocesses** (the sidebar cog or `/subprocesses`) shows a full-width tree of sessions, tool commands and sampled job members. Live jobs come from this app instance. **All** adds saved jobs across the profile. **Active** hides finished jobs and inactive sessions. Click the arrows or use **←**, **→** and **Space** to fold branches. **Enter** opens the owning session. **Ctrl+C** copies the selected command or path.

Running entries stay first. Click **Recent**, **CPU** or **RAM** to rank siblings, or use **R**, **C** or **M**. Session rows show the highest CPU and RAM samples among their running jobs, or among saved jobs if idle. Command percentages are shares of total system capacity. Windows job members also show executable, PID, average CPU relative to one core and sampled working set. Sampling can miss short-lived children. Old commands and jobs that finish before a sample show `—` rather than invented measurements. A completed cell does not imply the notebook interpreter exited.

## Development

```sh
cargo test --locked --bin freehands
cargo test --locked --bin freehands
cargo test --locked --manifest-path gui/Cargo.toml
```

The `gui/` crate owns the window and accepts Ratatui buffers, typed events and a read-only subscription. The main binary owns all session operations. See the [UI source map](../src/bin/freehands/ui/README.md) and [design](../designs/gui.md). Test on a real desktop: verify typing, paste, resizing, peer departure, theme changes, and session switching. Complex text input, full terminal style fidelity, accessibility of grid contents, and multi-pane lifecycle are still in development.

## Credits and licenses

Phosphor, Zinc (Light/Dark), and Dracula are adapted from [ZGUI Gallery, b8bee09](https://github.com/zortax/zgui-gallery/tree/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/themes), [Apache-2.0](assets/Apache-2.0.txt). The CSS files contain token subsets for the pinned ZGUI schema, without gallery-only preview rules, and use Freehands typography. Midnight uses ZGUI's built-in preset. The native buttons use ZGUI's icon set and custom vector outlines.

[Geist](https://github.com/zortax/zgui-gallery/tree/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/fonts), copyright 2024 The Geist Project Authors, is bundled in regular and semibold weights under the [SIL Open Font License](assets/OFL-geist.txt).

Italic text can fall back to upright glyphs unless the selected font has an italic face installed on the system. The grid bundles regular and bold faces under the SIL Open Font License: [JetBrains Mono v2.304](https://github.com/JetBrains/JetBrainsMono/tree/v2.304/fonts/ttf), [license](assets/OFL-JetBrainsMono.txt), and [IBM Plex Mono](https://github.com/google/fonts/tree/main/ofl/ibmplexmono), [license](assets/OFL-IBMPlexMono.txt).
