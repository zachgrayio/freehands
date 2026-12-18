# Freehand

A terminal coding assistant for the OpenAI Responses API.

**Bash runs as your user, without a sandbox or confirmation.** Declining folder trust skips project instructions and skills but does not restrict shell access.

## Start on macOS or Linux

You need [stable Rust](https://rustup.rs/), a C compiler, Git and Bash. Install once from this repository. With `~/.cargo/bin` on your `PATH`, you can run `freehand` from any project.

```bash
cargo install --path . --locked   # Run from the Freehand repository
freehand login                    # Sign in with ChatGPT, or set OPENAI_API_KEY instead

cd /path/to/your/project
freehand                          # Start a new session
freehand -c                       # Continue the latest session in this folder
freehand --resume                 # Browse saved sessions
freehand sessions --all           # List recent sessions across folders
freehand sessions export ID       # Print Markdown using a session ID or unique prefix

freehand mcp --help               # Manage MCP servers and tools
freehand acp                      # Launch command for an ACP-compatible editor
```

For `gpt-6.3-astra`, agent turns request low text verbosity and all-turn reasoning context without requesting a reasoning summary. This does not change your selected reasoning effort.

## In a session

- `/help` — See all commands and keyboard shortcuts.
- `/undo` — Review and restore files changed in the last turn.
- `/worktree` — Move this session to a Git worktree or start an isolated one.

## Working with other sessions

Sessions in the same folder discover each other automatically. Press **F2** or use `/peers` to see plans and reserved files.

Bash requests include a command and a plain-language description, with an optional timeout. Peered sessions also declare intended write paths in `editing`. Read-only calls need no write paths.

One agent can edit `file_a.rs` while another updates `README.md` concurrently. If both declare edits to `file_a.rs`, the second waits. If the first changes it, the second must reread it before retrying.

Use `/worktree` for an isolated checkout, in which case peering is not a factor unless you explicitly share the same worktree across multiple terminal sessions.

[How peering works](docs/peering.md) explains reservations, Git checkpoints, conflict detection and recovery.
