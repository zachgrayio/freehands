# Freehands

A terminal coding assistant for the OpenAI Responses API.

**Tools run as your user, without a sandbox or confirmation.** Declining folder trust skips project instructions and skills but does not restrict shell access.

## Start on macOS or Linux

You need [stable Rust](https://rustup.rs/), Git, Bash and native build tools. On Linux, also install `bubblewrap` and `rsync`. Cargo [prepares OCaml](ocaml/README.md#build-once) on the first build. With `~/.cargo/bin` on your `PATH`, you can then run `freehands` from any project.

```bash
cargo install --path . --locked     # Run once from this repository
freehands login                    # Sign in with ChatGPT, or set OPENAI_API_KEY instead

cd /path/to/your/project
freehands                          # Start with the built-in OCaml notebook
freehands --tool bash              # Use Bash instead for this launch
freehands -c                       # Continue the latest session in this folder
freehands --resume                 # Browse saved sessions
freehands sessions --all           # List recent sessions across folders
freehands sessions export ID       # Print Markdown using a session ID or unique prefix

freehands mcp --help               # Manage MCP servers and tools
freehands acp                      # Launch command for an ACP-compatible editor
```

ChatGPT login defaults to WebSockets for live steering. If the provider rejects a steer, Freehands queues it for the next step. If the WebSocket upgrade is unavailable, Freehands can fall back to HTTP/2 before submitting a request. It never retries over HTTP after sending a WebSocket request.

- `freehands --chatgpt-websocket=false` or `FREEHANDS_CHATGPT_WEBSOCKET=false` selects HTTP/2 and queues messages for the next step.
- SELF sends only new input by default when it can reuse the previous response on the same WebSocket (ChatGPT or API key). The editable transcript stays local with `store: false`. Editing earlier history or reconnecting sends full history again. Use `freehands --self-continuation=false` or `FREEHANDS_SELF_CONTINUATION=false` to always send full history without disabling steering.

## OCaml mode

By default, the agent gets one tool: a [persistent OCaml notebook](docs/ocaml_mode.md) with Shexp. It can run programs, reuse functions and keep large results out of the conversation.

For **classic Freehand mode**, run `freehands --tool bash`. To make Bash the default, set `FREEHANDS_TOOL=bash` or `"tool": "bash"` in `~/.freehands/config.json`.

## Upgrading from the Rust `freehand` CLI

Close old sessions before starting `freehands`. On first use, Freehands copies Rust sessions and their Undo history from `~/.freehand` into `~/.freehands`. Run `freehands --resume` to pick up where you left off. Busy checkouts retry on the next launch.

Python sessions, credentials and folder trust stay in the old profile. Sign in again if needed. A custom `--home` or `FREEHANDS_HOME` skips automatic import.

## In a session

- `/help` — See all commands and keyboard shortcuts.
- **F6** — Edit the working context budget and automatic compaction threshold. See [model settings](docs/models.md).
- `/undo` — Review and restore files changed in the last turn.
- `/worktree` — Move this session to a Git worktree or start an isolated one. Before your first message, `--resume` lists the session under its branch name.

## Working with other sessions

Sessions in the same folder discover each other automatically. Press **F2** or use `/peers` to see plans and reserved files.

Tool requests include a plain-language description and an optional timeout. Peered sessions also declare intended write paths in `editing`. Read-only calls need no write paths.

One agent can edit `file_a.rs` while another updates `README.md` concurrently. If both declare edits to `file_a.rs`, the second waits. If the first changes it, the second must reread it before retrying.

Use `/worktree` for an isolated checkout, in which case peering is not a factor unless you explicitly share the same worktree across multiple terminal sessions.

[How peering works](docs/peering.md) explains reservations, Git checkpoints, conflict detection and recovery.

## Development

Install [Nextest](https://nexte.st/docs/installation/pre-built-binaries/) 0.9.154 or later, then run `cargo nt` for the test suite or `cargo nt --test acp` for one target. CI runs `cargo nt --all-targets` to include examples. Without Nextest, use `cargo test --locked --all-targets`.
