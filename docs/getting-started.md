# Getting started

Freehands uses the OpenAI Responses API. **Run it only in trusted environments.** Tools, including plugins and human REPL cells, run as your user without a sandbox or confirmation. Declining folder trust skips project instructions and skills; it does not restrict tool access.

## Install

Build from source using the steps below. If you already have a release archive, extract it into a private directory and add that directory to `PATH`. Keep `freehands`, its `freehands_NAME` workers and the `code_modes/` manifests together. Freehands looks beside its own executable, not in the project you open.

### Build from source

Install [Rust through rustup](https://rustup.rs/), Git, Bash, curl, Python 3 and a C/C++ toolchain. The repository [pins Rust](../rust-toolchain.toml). The first build downloads dependencies, prepares a [private OCaml switch](../code_modes/ocaml/README.md#build-once) and fetches a native V8 library. You do not need system installations of OCaml, opam or Node.js.

- **Linux:** Install `make`, `patch`, `unzip`, `rsync` and `bubblewrap`. For a desktop build, see the [CI package list](../tools/ci/Dockerfile) for Clang, CMake, pkg-config, font and windowing dependencies.
- **macOS:** Install the Xcode command line tools.
- **Windows x64:** Use Git for Windows, the MSVC Rust toolchain, Visual Studio C++ tools and the Windows SDK. See [desktop setup](../gui/README.md) if Python resolves to the Store alias.

From the repository root, run `cargo xtask install` for the terminal, desktop, ACP and all bundled modes. For a headless installation with the same providers, run `cargo xtask install --no-default-features` instead.

`cargo xtask install` verifies the distribution before copying it to `bin/` under `--root DIR`, `CARGO_INSTALL_ROOT`, `CARGO_HOME` or `~/.cargo`, in that order. It replaces matching files. Close running copies first on Windows. Cargo does not track this installation. Plain `cargo install --path .` installs only the host.

## Sign in

```sh
freehands code_mode list   # Expect bash, javascript, ocaml and starlark
freehands login            # Sign in with ChatGPT in your browser
freehands doctor           # Check credentials and model access
```

Alternatively, set `OPENAI_API_KEY` in the environment and skip `login`. The default `--auth auto` prefers a compatible saved ChatGPT login. Use `--auth api` or `--auth chatgpt` to require one route. Keep credentials outside the checkout.

## Start a session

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

The default [notebook](collaborative-notebooks.md) uses OCaml. In the terminal or desktop, open **Code** to follow the agent's work. To have two sessions coordinate edits, start them in the same directory with the same Freehands home. See [peering](peering.md) for what they share.

## Shared context

With `--memory self` (the default), the agent can edit its local `transcript.json` between model requests. For example, ask it to keep a failing test and the diagnosis but trim the build logs.

Open **Context** (`/context`) to review what the model will see next. While the agent is idle, select an item and confirm **Delete item**. Removing either a tool call or its result removes the pair. The prompt prefix is read-only.

```mermaid
flowchart LR
    Model[Agent edits] --> T[Local transcript]
    User[Your Context edits] --> T
    T --> R[Next model request]
    J[Session journal] --> C[Chat history]
```

![Review a tool call and its result in the Context tab](images/context.png)

`/context path` shows the file path. Editing context does not undo files, change live [notebook bindings](collaborative-notebooks.md) or erase the chat journal, diagnostics or previously sent data. With `--memory api`, the server manages history instead; there is no editable local transcript. See [model and compaction settings](models.md).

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

In the settings editor, save with Ctrl+S. Theme changes apply immediately; restart to load other defaults. A resumed session can have its own [code mode](collaborative-notebooks.md). See [peering](peering.md) before changing edit declarations.

## Steering and request reuse

Enter queues a follow-up. Ctrl+Enter steers the current turn when supported. If steering is rejected, the message waits for the next step. ChatGPT login defaults to WebSockets and can fall back to HTTP/2 before submission, never after sending a WebSocket request. `--chatgpt-websocket=false` selects HTTP/2 and queues messages for the next step.

SELF uses `store: false`. On the same live WebSocket it can send just new input. Editing earlier history or reconnecting sends full history again. Use `--self-continuation=false` to always send full history without disabling steering. Non-loopback custom providers require `--self-continuation=true` to opt in.

## Development

Run these commands from the repository root. Install [Nextest](https://nexte.st/docs/installation/pre-built-binaries/) 0.9.154 or later for the test suite.

| Goal | Command |
|---|---|
| Build the debug host and all workers before running tests | `cargo xtask build` |
| Launch from source with application flags | `cargo xtask run --release -- --gui` |
| Build one provider | `cargo build --locked -p freehands_starlark` |
| Exercise all workspace targets as in [CI](../.buildkite/README.md) | `cargo nt --workspace --all-targets` |
| Check [editor integration](acp.md) only | `cargo nt --test acp` |
| Verify a disposable debug archive | `cargo xtask package --check` |
| Create and verify a native release archive | `cargo xtask package` |

A plain `cargo build --locked` builds the host, not the complete distribution. Both packaging commands verify the extracted distribution and each provider in isolation. To verify the [V8](https://github.com/denoland/rusty_v8) download against the release checksums, run `bash tools/ci/v8.sh cargo xtask build` on a supported target. `cargo fetch` alone does not fetch the native archive.
