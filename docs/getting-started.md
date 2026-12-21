# Getting started

Freehands uses the OpenAI Responses API. **Run it only in trusted environments.** Tools, including plugins and human REPL cells, run as your user without a sandbox or confirmation. Declining folder trust skips project instructions and skills; it does not restrict tool access.

## Install

On macOS or Linux, install [stable Rust](https://rustup.rs/), Git, Bash, Python 3 and native build tools. On Linux add `bubblewrap` and `rsync`. Cargo [prepares OCaml](../code_modes/ocaml/README.md#build-once) on the first build. From the repository root:

```sh
cargo xtask install             # Desktop, terminal and all four providers
freehands code_mode list
freehands login                 # ChatGPT, or set OPENAI_API_KEY instead
```

For a headless host use `cargo xtask install --no-default-features` instead. Plain `cargo install --path .` omits the providers. For a release archive, keep the contents together in a trusted directory and add it to `PATH`.

Start in your project directory:

```sh
freehands                         # Terminal, new session
freehands --gui                   # Desktop workspace chooser
freehands -c                      # Continue the latest session here
freehands --resume                # Browse saved sessions
freehands --tool javascript       # Override the launch mode
freehands exec "Run the tests"    # One task, solo unless you add --peer
freehands exec --json - < task.txt
```

`exec` saves a session and prints the final answer. `--json` includes the session ID, usage and tool counts. Failures exit nonzero. Use `freehands --help` for CLI commands, `/help` in chat, or see [editor setup](acp.md).

## Shared context

In `--memory self` (the default), the agent can edit the local `transcript.json` between model requests. Ask it to keep the failing test and its diagnosis but trim the build logs. In **Context** (`/context`), inspect the result. While idle, select a stale item and confirm **Delete item**. Removing either half of a tool call removes the pair. The prompt prefix is read-only.

```mermaid
flowchart LR
    Model[Agent edits] --> T[Local transcript]
    User[Your Context edits] --> T
    T --> R[Next model request]
    J[Session journal] --> C[Chat history]
```

`/context path` shows the file. Editing context does not undo files, change live [notebook bindings](code_modes.md) or erase the chat journal, diagnostics or previously sent data. With `--memory api`, the server manages history instead; there is no editable local transcript. See [model and compaction settings](models.md).

## Settings

Use `/settings` or merge fields into `$FREEHANDS_HOME/config.json` (normally `~/.freehands/config.json`). For example:

```json
{
  "theme": "midnight",
  "tool": "ocaml",
  "parallel_reads": 4,
  "advertise_editing": true,
  "peer_claim_wait_ms": 5000
}
```

Save with Ctrl+S. Theme changes apply immediately; restart to load other defaults. A resumed session can have its own [code mode](code_modes.md). See [peering](peering.md) before changing edit declarations.

## Steering and request reuse

Enter queues a follow-up. Ctrl+Enter steers the current turn when supported. If steering is rejected, the message waits for the next step. ChatGPT login defaults to WebSockets and can fall back to HTTP/2 before submission, never after sending a WebSocket request. `--chatgpt-websocket=false` selects HTTP/2 and queues messages for the next step.

SELF uses `store: false`. On the same live WebSocket it can send just new input. Editing earlier history or reconnecting sends full history again. Use `--self-continuation=false` to always send full history without disabling steering. Non-loopback custom providers require `--self-continuation=true` to opt in.

## Development

Use `cargo xtask run --release` or `cargo xtask run --release -- --gui` to build and launch with all providers. Install [Nextest](https://nexte.st/docs/installation/pre-built-binaries/) 0.9.154 or later, build debug providers with `cargo xtask build`, then run `cargo nt --workspace` or `cargo nt --test acp`. [Buildkite](../.buildkite/README.md) runs `cargo nt --workspace --all-targets`.
