# Native Freehands workspace

From the repository root, install the [usual prerequisites](../README.md), plus a working Python 3 for Stylo's build script. On Windows, if `python.exe` is a Store alias, set `$env:PYTHON3 = (uv python find)` in PowerShell or set `PYTHON3` to a Python executable path.

```sh
cargo run --locked --features gui -- --gui
cargo run --locked --features gui -- --gui --resume
cargo install --locked --path . --features gui
```

After installation, start `freehands --gui` in a project. Use `--gui -c` for the latest session here or `--gui --resume ID` to open a specific session. Plain `freehands` still opens the terminal. Builds without the feature do not compile the graphics stack.

**This is a live agent, not the renderer demo.** It uses your existing Freehands profile and account, including folder trust, keys, and history. Tools run as your user without confirmation or sandboxing. Closing the window requests cancellation, not background execution.

## Navigation

- **New session** starts a fresh session in this window. **All sessions** opens the TUI browser across folders. The rail also shows up to ten recent conversations other than the current one. Clear or send your draft before switching. Session changes are available when idle.
- **Live agents** opens the peer drawer. The sidebar listens to the active workspace's public peer feed, including activity, reservations and messages. It does not create another participant. Launch another `freehands --gui` or `freehands` in the same checkout to run a second agent. Each window currently hosts one live session. Switching sessions is not splitting a pane.
- **Find in chat** and **Context settings** send the existing F4 and F6 shortcuts. The sidebar toggle is at the left of the toolbar. Click the chat to return keyboard focus.
- The appearance menu and `/theme NAME` share the existing saved `theme` setting. New profiles default to **Phosphor**. Choose `light`, `dark`, `midnight`, `dracula`, `phosphor`, `slate`, `paper` or `grove`. The sidebar uses proportional Geist; the cell grid uses a system monospace font. Palette colors correspond, but GUI effects and native controls are not part of terminal output.

## Development

```sh
cargo test --locked --bin freehands
cargo test --locked --features gui --bin freehands
cargo test --locked --manifest-path gui/Cargo.toml
```

The `gui/` crate owns the window and accepts Ratatui buffers, typed events and a read-only subscription. The main binary owns all session operations. See [the design](../designs/gui.md). Test on a real desktop: verify typing, paste, resizing, peer departure, theme changes, and session switching. Complex text input, full terminal style fidelity, accessibility of grid contents, and multi-pane lifecycle are still in development.

## Credits and licenses

Phosphor, Zinc (Light/Dark), and Dracula are adapted from [ZGUI Gallery, b8bee09](https://github.com/zortax/zgui-gallery/tree/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/themes), [Apache-2.0](assets/Apache-2.0.txt). The CSS files contain token subsets for the pinned ZGUI schema, without gallery-only preview rules, and use Freehands typography. Midnight uses ZGUI's built-in preset. The native buttons use ZGUI's icon set and custom vector outlines.

[Geist](https://github.com/zortax/zgui-gallery/tree/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/fonts), copyright 2024 The Geist Project Authors, is bundled in regular and semibold weights under the [SIL Open Font License](assets/OFL-geist.txt).
