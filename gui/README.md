# Freehands desktop

[Install with the default features](../docs/getting-started.md#install), then run `freehands --gui`. On Windows, point `PYTHON3` at a working Python interpreter if the Store alias interferes with Stylo's build script.

The workspace chooser does not start an agent until you open or create a session. To continue the latest session in the current directory, run `freehands --gui -c`. Switching sessions leaves open agents running. Closing the window stops them. **Tools run as your user without sandboxing or confirmation.**

## Working in a session

- **Code:** Follow the agent's cells or [run your own](../docs/collaborative-notebooks.md#share-a-repl) in the same interpreter between turns.
- **Context:** [Review and edit the working transcript](../docs/getting-started.md#shared-context) without changing the chat history.
- **Peers:** See [plans, reservations and edits](../docs/peering.md#try-it) from other sessions in the same checkout.
- **F5 warnings:** When the app writes to stdout or stderr, this shortcut appears beside the model in chat. Press F5 to view the latest 32 KiB across sessions in this window. Scroll with the wheel or arrow keys and press Esc to close. The same shortcut works in the TUI.

Choose a theme in the appearance menu or use `/theme NAME`. The [illustrated workflow](../README.md#working-with-freehands) shows Midnight, Paper and Dracula in the desktop app with scripted local responses and sample data.

## Architecture

```mermaid
flowchart LR
    Window[Native window] -->|Focused input| Chat[Session chat worker]
    Chat -->|Latest Ratatui frame| Grid[GPU grid]
    Grid --> Window
    Chat <--> Agent[Session agent]
    Agent -->|Public peer view| Window
```

The main binary owns a worker per open session. Each uses the terminal's chat loop, its own agent, session lock and code mode. The `gui` crate renders the selected session on the window's shared device. It does not launch a shell or register another peer. See the [UI source map](../src/bin/freehands/ui/README.md).

## Desktop icons

Windows builds embed the Freehands icon in `freehands.exe`. On Linux and macOS, run `cargo xtask build --release` and then `sh icons/install.sh` from the repository root. On Linux this installs or replaces `~/.local/bin/freehands` and adds a per-user desktop entry. On macOS it creates or updates `~/Applications/Freehands.app`. Both launch with `--gui`.

Run `uv run --with pillow icons/render.py` to regenerate the icons from `icons/mark.rs` using the GUI terminal's font renderer. The checked-in capture uses Windows' Segoe UI Symbol fallback for Braille. Other systems may select a different fallback.

## Credits and licenses

Phosphor, Zinc (Light/Dark), and Dracula are adapted from [ZGUI Gallery, b8bee09](https://github.com/zortax/zgui-gallery/tree/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/themes), [Apache-2.0](assets/Apache-2.0.txt). The CSS files contain token subsets for the pinned ZGUI schema, without gallery-only preview rules, and use Freehands typography. Midnight uses ZGUI's built-in preset. The native buttons use ZGUI's icon set and custom vector outlines.

[Geist](https://github.com/zortax/zgui-gallery/tree/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/fonts), copyright 2024 The Geist Project Authors, is bundled in regular and semibold weights under the [SIL Open Font License](assets/OFL-geist.txt).

Italic text can fall back to upright glyphs unless the selected font has an italic face installed on the system. The grid bundles regular and bold faces under the SIL Open Font License: [JetBrains Mono v2.304](https://github.com/JetBrains/JetBrainsMono/tree/v2.304/fonts/ttf), [license](assets/OFL-JetBrainsMono.txt), and [IBM Plex Mono](https://github.com/google/fonts/tree/main/ofl/ibmplexmono), [license](assets/OFL-IBMPlexMono.txt).
