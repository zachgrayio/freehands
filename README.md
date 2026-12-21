# Freehands

A terminal coding assistant for the OpenAI Responses API.

**Tools run as your user, without a sandbox or confirmation.** Declining folder trust skips project instructions and skills but does not restrict shell access.

## Native workspace (experimental)

The default build includes the native workspace. Run `cargo xtask run --release -- --gui` to build and start it with every provider. `cargo xtask build` writes native binaries under `target/<host>/debug/`, where `rustc --print host-tuple` reports `<host>`. The native window hosts the same terminal UI with a session sidebar, live agent activity and an appearance menu. The default build needs Python 3 for Stylo. For a terminal-only build, add `--no-default-features` to `cargo build`. See [the native workspace guide](gui/README.md) for setup and current limits.

## Run from source

```sh
cargo xtask run --release                  # Terminal
cargo xtask run --release -- --gui         # Desktop
cargo xtask run --release -- --tool starlark
```

Omit `--release` for debug builds. Plain `cargo run` and `cargo install --path .` only build the host, not the providers.

## Install on macOS or Linux

You need [stable Rust](https://rustup.rs/), Git, Bash, Python 3 and native build tools. On Linux, also install `bubblewrap` and `rsync`. Cargo [prepares OCaml](code_modes/ocaml/README.md#build-once) on the first build. For prebuilt releases, extract the whole archive to a trusted directory and add that directory to `PATH`.

```bash
cargo xtask install               # Install the verified distribution into Cargo's bin directory
freehands login                    # Sign in with ChatGPT, or set OPENAI_API_KEY instead

cd /path/to/your/project
freehands                          # Start with the bundled OCaml notebook
freehands --tool bash              # Use Bash instead for this launch
freehands -c                       # Continue the latest session in this folder
freehands --resume                 # Browse saved sessions
freehands sessions --all           # List recent sessions across folders
freehands sessions rename ID "New title"  # Rename a closed session by ID or unique prefix
freehands sessions export ID       # Print Markdown using a session ID or unique prefix

freehands rg -n 'TODO' src         # Run the linked ripgrep CLI without starting an agent
freehands mcp --help               # Manage MCP servers and tools
freehands acp                      # Launch command for an ACP-compatible editor
freehands exec "Run the unit tests and summarize failures"
freehands exec --json - < task.txt # One task on stdin, one JSON result on stdout
```

Embedded tools use `freehands <tool> [args...]`. For example, `freehands rg --help` goes directly to ripgrep, without login or agent initialization. Bash mode and the JavaScript, OCaml and Starlark command helpers [use it automatically](docs/ocaml_mode.md#batch-file-discovery) when `rg` is missing.

`exec` runs **unsandboxed** in the current directory. It uses the normal local tools and saves a fresh session. It runs solo unless you pass `--peer`. By default it prints the final answer; `--json` includes session ID, usage and tool counts. Errors exit nonzero. Use `freehands exec --help` for limits and options.

To rename the current session, type `/rename New title` in chat. In the GUI, right-click a session and choose **Rename session…**.

During a turn, **Enter** queues a follow-up for the next turn. **Ctrl+Enter** steers the current turn when the terminal supports modified keys. **Alt+↑** recalls pending input.

ChatGPT login defaults to WebSockets for live steering. If the provider rejects a steer, Freehands queues it for the next step. If the WebSocket upgrade is unavailable, Freehands can fall back to HTTP/2 before submitting a request. It never retries over HTTP after sending a WebSocket request.

- `freehands --chatgpt-websocket=false` or `FREEHANDS_CHATGPT_WEBSOCKET=false` selects HTTP/2 and queues messages for the next step.
- SELF sends only new input by default when it can reuse the previous response on the same WebSocket (ChatGPT or API key). The editable transcript stays local with `store: false`. Editing earlier history or reconnecting sends full history again. Use `freehands --self-continuation=false` or `FREEHANDS_SELF_CONTINUATION=false` to always send full history without disabling steering. Custom providers outside loopback require an explicit `--self-continuation=true` to opt in.

## Code modes

By default, the agent gets one tool: a [persistent OCaml notebook](docs/ocaml_mode.md) with Shexp. It can run programs, reuse functions and keep large results out of the conversation.

Use `/code NAME` between turns to switch this session, or change `tool` in Settings for new sessions. Run `freehands --tool javascript` for a V8 notebook or `freehands --tool starlark` for a Starlark notebook with frozen checkpoints. Use `freehands code_mode list` to see installed modes. See [code modes and the executable plugin protocol](docs/code_modes.md) for examples and installation.

For **classic Freehand mode**, run `freehands --tool bash`. To make Bash the default, set `FREEHANDS_TOOL=bash` or `"tool": "bash"` in `~/.freehands/config.json`.

## In a session

- `/help` — See all commands and keyboard shortcuts.
- `/settings` — Edit global defaults, even during a turn. The desktop cog opens the same editor without requiring a session.
- **F6** — Edit the working context budget and automatic compaction threshold. See [model settings](docs/models.md).
- `/undo` — Review and restore files changed in the last turn.
- `/worktree` — Move this session to a Git worktree or start an isolated one. Before your first message, `--resume` lists the session under its branch name.

The settings editor shows the path to `$FREEHANDS_HOME/config.json` (normally `~/.freehands/config.json`). Select a field with **↑/↓** and press **Enter** to edit, or click it. **Delete** removes the selected override. **Tab** switches between the form and the highlighted JSON editor. Wide windows show both panes. **Ctrl+S** saves the shared draft; **Ctrl+D** discards it and closes the editor. **Esc** returns to the previous view. Theme changes apply immediately after saving. Restart Freehands to pick up all other defaults. CLI and environment overrides still take precedence.

Open a fullscreen inspector with `/peers`, `/outbox`, `/context`, `/code`, `/edits`, `/trace`, or `/subprocesses` (also `/processes`). In split views, drag the divider left or right. Use **↑/↓** or the wheel over the list to select one item at a time. Scroll over the details to read line by line. **Esc** returns to chat.

During a turn, the TUI opens these inspectors in read-only mode. Notebook cells, processes and peers update live. Press **F5** to refresh saved records. **Esc** returns to chat without stopping the turn; **Ctrl+C** interrupts it. When the agent is idle, the open inspector regains its usual controls. `/usage`, `/help` and `/copy` also work during a turn.

In `/subprocesses`, expand a session or command with **→** and collapse it with **←**. **A** toggles Active/All. Sort by **R**ecent, **C**PU, or **M**emory. Running jobs always come first. Live samples cover this app instance; history comes from the profile.

Drag across text in either pane to copy it on release. In idle record views, **Ctrl+C** copies the selected command or detail without screen wrapping. In Context and Trace, **F2** switches between the readable detail and the full JSON record when both are available.

In `/code`, **Tab** accepts the first matching live binding, keyword or common function. JavaScript, OCaml and Starlark check syntax locally after a short pause without evaluating or uploading drafts. A plugin can also opt into receiving drafts for syntax checks. **Ctrl+Enter** or **Run cell** evaluates the phrase in the session's live notebook. Type errors appear at evaluation.

With the desktop terminal focused, hold **Ctrl** (**Cmd** on macOS) and press `+` or `=` to zoom in, `-` or `/` to zoom out, or `0` to reset. The sidebar and tabs stay the same size.

In the desktop sidebar, **Filter sessions** matches a workspace path or session title without opening the session. Use **+** beside a workspace to start a session or create a worktree. Right-click a running session to **End session** and keep its history. **Delete session…** asks for confirmation, then ends the session and moves its history to the session trash. Deleting the last session in a managed worktree opens a separate cleanup prompt. Removing the checkout is optional and keeps the branch.

## Working with other sessions

Sessions in the same folder discover each other automatically. Press **F2** for a quick view. `/peers` and `/outbox` open the same read-only inspector. Choose **All participants**, **Me**, or a peer. The right pane shows indexed Outbox messages above lock, release, and edit events, newest first. Use **Tab** to switch lists, **↑/↓** or the wheel to select entries, and **PgUp/PgDn** to read details. **Home** returns to the latest entry.

Each session keeps up to 1,000 observed outbox updates per participant and the latest 1,000 lock and edit events in memory, even when the inspector is closed. History starts when you connect and resets when you end the session.

Tool requests include a plain-language description and an optional timeout. Peered sessions also declare intended write paths in `editing`. Read-only calls need no write paths.

One agent can edit `file_a.rs` while another updates `README.md` concurrently. If both declare edits to `file_a.rs`, the second waits. If the first changes it, the second must reread it before retrying.

Use `/worktree` for an isolated checkout, in which case peering is not a factor unless you explicitly share the same worktree across multiple terminal sessions.

[How peering works](docs/peering.md) explains reservations, Git checkpoints, conflict detection and recovery.

### Peering benchmark

In a PeerBench pilot, **peered pairs finished sooner and cost less in all five scenarios**. Each pair ran two concurrent Freehands sessions in one checkout, using the same build and independent OCaml notebooks. Peered and unpeered pairs each passed 9 of 10 feature checks.

| Reduction vs. unpeered sessions | All five scenarios | Without Click |
|---|---:|---:|
| Wall time | 21.8% | 13.7% |
| Input tokens | 29.2% | 20.9% |
| Reasoning tokens | 24.5% | 15.6% |
| Estimated cost | 18.0% | 12.9% |

These are historical results from one completed run per configuration per scenario. See [peering benchmark details](docs/peering.md#peering-benchmark) for the per-scenario results, methodology and why we also report totals without Click.

## Development

Install [Nextest](https://nexte.st/docs/installation/pre-built-binaries/) 0.9.154 or later, build the debug providers with `cargo xtask build`, then run `cargo nt --workspace` for the test suite or `cargo nt --test acp` for one target. [Buildkite](.buildkite/README.md) runs `cargo nt --workspace --all-targets`.
