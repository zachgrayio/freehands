# Freehands renderer lab

Run from the repository root with Rust and Python 3 (needed by Stylo):

```sh
cargo run --locked --manifest-path gui/Cargo.toml
cargo test --locked --manifest-path gui/Cargo.toml
```

On Windows, if `python.exe` is a Store alias, set `$env:PYTHON3 = (uv python find)` in PowerShell or set it to a Python executable path.

Click a pane or tab to it, type, and press Enter to replay its simulated stream. Rotate the split and resize the window. No credentials, sessions, agent requests, or tools are used. This is a prototype, not the `--gui` switch. See [the design](../designs/gui.md).

## Theme and licenses

The dark-only Phosphor design comes from [ZGUI Gallery at b8bee09](https://github.com/zortax/zgui-gallery/tree/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/themes/phosphor), [Apache-2.0](assets/Apache-2.0.txt). `assets/phosphor.css` retains the typed theme properties from `dark.css`. The stylesheet in `src/main.rs` adapts the remaining surface properties, backdrop, glow and `extras.css` button rules to this layout. Gallery-specific preview and editor rules are omitted. The grid uses the terminal foreground and background, not the shell font or shadow effects.

[VT323](https://github.com/zortax/zgui-gallery/blob/b8bee0903cebc987726c3f0786954aaaa6c45a2b/assets/fonts/VT323.ttf), copyright 2011 The VT323 Project Authors, is distributed unmodified under [SIL OFL 1.1](assets/OFL-vt323.txt). It is registered for the GUI chrome only. The CLI respects the terminal emulator's font and any saved Freehands theme. Use `/theme phosphor` to switch explicitly, or `/theme slate` for the former default.
