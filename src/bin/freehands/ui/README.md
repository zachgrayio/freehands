# UI source map

Start at [mod.rs](mod.rs). For desktop setup, see [Freehands desktop](../../../../gui/README.md). Both frontends run `chat::drive` and render Ratatui frames.
The GUI runs one chat worker per open session. It does not launch a terminal.

| Change | Start here |
| --- | --- |
| Terminal setup, mouse capture, restoration, resume hint | `tui/mod.rs` |
| Terminal inspector loop, cancellation, returning to chat | `tui/inspector.rs` |
| Desktop event loop and shutdown | `gui/mod.rs` |
| Start, resume, rename, stop or delete a session | `gui/sessions.rs` and `gui/panel.rs` |
| Desktop workspace rows, tab selection, frame and input routing | `gui/catalog.rs` and `gui/surface.rs` |
| Native window, sidebar controls, dialogs, fonts and GPU grid | [freehands-gui](../../../../gui/src/), especially [navigation](../../../../gui/src/navigation/) |
| Host drawing and worker notifications, event buffering | `host.rs` and `events.rs` |
| Trust, history replay, idle input, running turns | `chat/startup.rs`, `chat/history.rs`, `chat/mod.rs`, `chat/turn.rs` |
| Slash commands, session switches, worktrees | `chat/commands/` |
| Composer, keyboard and mouse, footer and frame | `chat/prompt/`, `chat/interaction/`, `chat/view/` |
| Scrollback, tool output and file changes | `chat/feed/render/`, `chat/feed/fold/`, `chat/feed/fold/diff/` |
| Inspector data, input, rows and split panes | `inspector/{data,input,row,render}.rs` |
| Context editing and source input | `inspector/transcript.rs`, `inspector/editor.rs` |
| Live notebook, subprocess tree, peer timelines | `inspector/notebook/`, `inspector/processes/`, `inspector/activity.rs` |
| Text cleaning, highlighting, themes, selection and clipboard | `shared/` |

## Ownership

- Both hosts capture process output. Only `tui/` draws to a separate console handle and restores terminal modes. Keep native dependencies behind the `gui` feature.
- The native crate sends typed actions. The binary owns session locks and state. Route changes to an open session through its worker, not the currently selected row.
- Inspectors emit intents. The desktop routes them in `gui/surface.rs`; the terminal routes them in `tui/inspector.rs`. The session owner executes commands in `chat/commands/inspector.rs`.
- When changing a disclosure, keep its layout and hit testing together. Test the rendered result in `chat/view/tests/`.

## Checks from the repository root

Build the standalone workers first. Run the relevant [Nextest checks](../../../../docs/getting-started.md#development) for the affected frontend:

```sh
cargo xtask build
cargo nt --bin freehands
cargo nt --no-default-features --bin freehands
cargo nt -p freehands-gui
cargo nt --test protocol inspector
```
