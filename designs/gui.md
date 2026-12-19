# Native workspace for Freehands

Status: experimental `freehands --gui` with Cargo feature `gui`. One live session per window. Split panes and a multi-session manager are design goals, not yet implemented.

## Product

Keep the terminal chat, put it in a native workspace. Like [Freehand Python](https://github.com/microsoft/FreeHand/blob/main/desktop/README.md), show projects and recent conversations in a left sidebar. Unlike its Electron client, HTTP/SSE server and per-session controllers, draw the existing Ratatui UI directly. A session pane is not a shell. No browser, local HTTP listener, ACP loopback, terminal emulator or child copy of Freehands is required. Agent tools still run normally, with the same permissions and trust prompts as the CLI.

```
ZGUI window (main thread, one wgpu device)
  sidebar: search, project -> sessions, status, new, resume, settings
  split tree: focused pane | second pane ...
    Ratatui frame -> cell grid -> shared-device renderer -> ZGUI surface
    focused input -> per-pane event queue -> existing TUI update loop
  session manager (Tokio)
    session ID -> Agent + Control + TUI state + journal + peer membership
```

Use `zgui-ui` (shadcn-style controls) for the shell. Keep markdown, command output, diffs, per-file Undo, editor, dialogs, peer views and context meters in one TUI implementation. This deliberately trades proportional chat typography and native document selection for feature parity. An ordinary shell tab, if ever needed, is a separate PTY feature.

## Session lifecycle

- Browse persisted sessions across folders, grouped by canonical cwd, keyed by full ID. Use the existing home, authentication, workspace trust, memory mode and model settings. Preserve `-c`, explicit `--resume ID`, and worktree launch semantics. Do not interpret switching a tab as opening a second owner of its session lock.
- New conversations may share a checkout. Each gets its own peer identity, cancellation, draft, turn queue, snapshots and reservation state. Validate contention, reread-after-conflict, and peer departure in one process as well as against CLI peers. Do not change process cwd to switch sessions. A worktree is optional, not a prerequisite for concurrency.
- Visibility is not liveness. Hidden sessions continue turns and journal updates; stop drawing them. Retain UI state and redraw the latest state on reveal. Surface unread activity, cost and status from structured events, not rendered text. Split panes route input only to the focused session. Drag to reorder or split; save layout by session ID, not pointers.
- Closing a pane hides it. Explicitly closing a session must resolve pending edits, cancel or finish active work, flush state, leave peering and release locks. Confirm before quitting with running agents. First release is in-process: process exit stops agents; no daemon or crash isolation is implied. A future background host would need a separate reconnect protocol.

## Frontend boundary

See the [UI source map](../src/bin/freehands/ui/README.md). `ui/chat/view/mod.rs` draws into a Ratatui `Frame`. Keep console ownership in `ui/tui/mod.rs` (raw mode, stdout, mouse capture, paste, restoration) separate from session initialization in `ui/chat/startup.rs`. Both hosts share the drawing and input boundary in `ui/host.rs` and `ui/events.rs`, including browser, trust and modal paths. Never call `ratatui::init` or `restore` from a GUI pane. Preserve real terminal behavior and ACP independently. Keep the native event loop on the main thread and bridge the existing Tokio runtime rather than nesting `block_on` calls.

Translate physical pixels and scale to whole columns and rows. Account for wide graphemes, combining characters, fallback fonts, styles, selection and cursor blink. Clip to the pane. Distinguish committed text/IME from physical shortcuts, handle paste as a single event, and translate pointer, drag and wheel coordinates after scaling. Coalesce redraws, not input or agent events. No per-cell DOM nodes. Expose text for accessibility; a rendered texture alone is not a screen-reader interface.

## Rendering decision

- [egui_ratatui](https://github.com/gold-silver-copper/egui_ratatui) demonstrates the embedded-backend pattern. It is not a ZGUI widget.
- [ZGUI surface](https://github.com/zachgrayio/zgui/blob/9b2a3658768df43eab5ad62bd10ea55b963636a6/examples/surface.rs) accepts custom rendering on the compositor device. Pin the fork by revision. ZGUI is experimental; verify Windows runtime behavior, not just cross-compilation. Its workspace fontique patch is not inherited by consumers.
- [ratatui-wgpu](https://github.com/Jesterhearts/ratatui-wgpu) targets compatible Ratatui and wgpu versions, but its builder requests its own device and its render surface traits are sealed. Do not assume texture sharing works. Evaluate a small external device/queue/target patch against a direct grid renderer. Keep the pane API independent of this choice. Avoid GPU readback, a device per pane or full-window CPU pixel transfers in production.
- `portable-pty` + Alacritty or Ghostty VT is a fallback for unmodified subprocesses, not a requirement for our own frames. ACP is for editor clients; using it for chat would require implementing presentation again.

## Milestones and gates

1. Isolated `gui/` Cargo project: two independent interactive Ratatui panes with deterministic simulated streaming, sidebar, resize and focus. No credentials or tools. Verify both panes share the host device. Test long lines, Unicode, mixed styles, switching focus while streaming, DPI, resize and idle CPU on Windows. Measure GPU time and memory before choosing the production renderer.
2. Extract the host boundary and exercise one real session. Compare identical frame buffers with the CLI, including paste, Undo, cancellation, trust and modal navigation. Keep non-GUI builds free of graphics compilation; gate desktop dependencies behind a Cargo feature when integrating `--gui`.
3. Add session browser, session locking, independent live sessions, split layout and peer tests. Test closing a busy window, reopening saved work and failure recovery. Never silently take over another process's session.
4. Validate Windows, macOS and Linux launch, font fallback, accessibility, keyboard-only navigation, idle power, device loss, packaging and visual regressions. Keep the ZGUI fork focused on framework fixes. Consider extracting the widget once the integration is stable.

## Implementation notes

The initial renderer spike (`6186fa4`) demonstrated two independent simulated streams on a shared device. The [live host](../gui/README.md) now uses a single real session and reuses the terminal startup and event loop. The console host alone owns stdout and terminal modes. A native session worker drives the same functions on the existing Tokio runtime. A watch channel keeps the latest frame; `SurfaceInvalidator` schedules painting. Glyphon shapes styled runs and draws text and background masks to `SurfaceRenderCx.view`, so we do not need a `ratatui-wgpu` fork. Theme changes go through the same command and config as the terminal.

The host subscribes through the agent's `peer_view()` watch receiver. This is the public projection of the iceoryx2 bus, not another registered editor or an independent CLI poll. Replacing the active workspace replaces the channel. The native listener clears departed state and shows public title, activity, task, claims, generation and the last received note. It never issues transcript RPCs, grants reservations, or bypasses session locks. UI navigation uses a separate action channel and cannot inject arbitrary agent prompts.

Before adding concurrent live panes, test host shutdown, editor focus, IME and accessibility, high-DPI alignment, and mixed-script font fallback on all platforms. Compare the CPU cost of the current in-memory backend with a backend that avoids the extra buffer copy. For optional human-operated shells, [zgui-terminal](https://github.com/zortax/zgui-terminal) is a byte-stream terminal; it is not needed to render a Ratatui frame.
