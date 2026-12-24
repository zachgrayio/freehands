# Freehands desktop

[Install Freehands](../docs/getting-started.md#install), then run `freehands --gui` (or `freehands --gui -c` to continue the latest session in the current directory). **Tools run as your user without sandboxing or confirmation.**

The workspace chooser does not start an agent until you open or create a session. Switching sessions leaves open agents running; closing the window stops them.

- **Chat:** [inline cells and the multi-runtime inspector](../docs/code-modes.md#inline-notebook) are on by default. Click a cell heading to expand it or [run your own](../docs/code-modes.md#share-a-repl) between turns. Use `/notebook` for classic Chat or `/code` for the standalone worksheet.
- **Context:** [review and edit the working transcript](../docs/getting-started.md#shared-context) without changing chat history.
- **Peers:** follow [plans, reservations and edits](../docs/peering.md#try-it) from other sessions in the same checkout.
- **F5 warnings:** opens the latest 32 KiB of stdout/stderr warnings across sessions in this window (also works in the TUI).
- **Themes:** switch in the appearance menu or with `/theme NAME`.

## Architecture

The main binary runs one chat worker per open session; the `gui` crate renders the selected session's Ratatui grid on a shared GPU surface without launching a terminal. See the [UI source map](../src/bin/freehands/ui/README.md).

## Desktop icons

Windows builds embed the Freehands icon in `freehands.exe`. On Linux and macOS, run `sh icons/install.sh` from the repository root to build and install Freehands with a desktop entry (`~/.local`) on Linux or create/update `~/Applications/Freehands.app` on macOS, both launching `freehands --gui`.

Regenerate icons from `icons/mark.rs` with `uv run --with pillow icons/render.py`.

## Credits and licenses

See [NOTICES.md](NOTICES.md) for theme and bundled font licenses (Apache-2.0 and SIL OFL).
