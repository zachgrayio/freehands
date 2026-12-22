# Getting started

**Run Freehands only in trusted environments.** Tools run as your user without a sandbox or confirmation. Declining folder trust skips project instructions and skills but does not restrict tools.

## Install

Install the [build prerequisites](#build-from-source), then run `cargo xtask install` from the repository root. For a headless build, use `cargo xtask install --no-default-features` instead. Both install the four standard code modes. For the experimental C++ notebook, use the [full Bazel build](../bazel/README.md).

If you have a release archive, extract it to a private directory and add it to `PATH`. Keep the executable, workers and `code_modes/` directory together.

### Build from source

Install [Rust through rustup](https://rustup.rs/), Git, Bash, curl, Python 3 and a C/C++ toolchain. The repository [pins Rust](../rust-toolchain.toml). The first build downloads dependencies, prepares a [private OCaml switch](../code_modes/ocaml/README.md#build-once) and fetches a native V8 library. You do not need system installations of OCaml, opam or Node.js.

- **Linux:** Install `make`, `patch`, `unzip`, `rsync` and `bubblewrap`. For a desktop build, see the [CI package list](../tools/ci/Dockerfile) for Clang, CMake, pkg-config, font and windowing dependencies.
- **macOS:** Install the Xcode command line tools.
- **Windows x64:** Use Git for Windows, the MSVC Rust toolchain, Visual Studio C++ tools and the Windows SDK. See [desktop setup](../gui/README.md) if Python resolves to the Store alias.

## Sign in

Run `freehands login` to sign in with ChatGPT, or set `OPENAI_API_KEY` outside the checkout. `freehands doctor` checks credentials and model access. If both are configured, Freehands prefers a compatible ChatGPT login. Use `--auth api` or `--auth chatgpt` to require one route.

## Start a session

Run `freehands` in your project directory. Try asking, "Where does this application start?" Open **Code** (`/code`) to follow the agent's work or [run a cell yourself](collaborative-notebooks.md#share-a-repl).

| Goal | Command |
|---|---|
| Choose a project in the desktop app | `freehands --gui` |
| Continue the latest session in this directory | `freehands -c` |
| Browse saved sessions | `freehands --resume` |
| Start with JavaScript instead of OCaml | `freehands --tool javascript` |
| Run one task and exit | `freehands exec "Run the tests"` |
| Read a task from a file and return JSON | `freehands exec --json - < task.txt` |

`exec` saves a session and prints the final answer. `--json` includes the session ID, usage and tool counts. Failures exit nonzero. Use `freehands --help` for CLI commands, `/help` in chat, or see [editor setup](acp.md).

Interactive sessions in the same directory [coordinate edits](peering.md#try-it). To opt in for a one-shot task, use `freehands exec --peer`.

With `freehands --tool bash exec`, each command runs in a fresh shell. The agent can run a build in the background and read its log in a later call. Background work stops when the task ends, is cancelled or times out. With `--peer`, commands must finish before releasing the workspace.

## Shared context

In SELF mode (the default), you and the agent can edit the working transcript without changing the chat history. For example, ask the agent to keep a failing test and its diagnosis but remove the build log.

### Remove one tool result

1. When the agent is idle, open **Context** (`/context`). Select a tool call or its output.
2. Press **Delete**, then **y** to remove the pair or **Esc** to cancel.

In the [latency example](collaborative-notebooks.md#share-a-repl), removing the route filter and its output leaves the summary in chat. Running `slow.length` in **Code** still returns `2`.

![The Context tab asks for confirmation before removing the route filter and its output together](images/context.png)

```mermaid
flowchart LR
    Model[Agent edits] --> T[Local transcript]
    User[Your Context edits] --> T
    T --> R[Next model request]
    J[Session journal] --> C[Chat history]
```

Edits affect future requests, not data already sent, files or diagnostic logs. The instruction prefix is read-only. `/context path` shows the local `transcript.json` path. With `--memory api`, the server manages history and there is no editable local transcript.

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

`cargo xtask install` verifies the distribution before copying it to `bin/` under `--root DIR`, `CARGO_INSTALL_ROOT`, `CARGO_HOME` or `~/.cargo`, in that order. It replaces matching files. Close running copies first on Windows. Cargo does not track this installation. Plain `cargo install --path .` installs only the host.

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
