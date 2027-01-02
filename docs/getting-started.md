# Getting started

**Run Freehands only in trusted environments.** Tools run as your user without a sandbox or confirmation. Declining folder trust skips project instructions and skills but does not restrict tools.

## Install

**Release archive:** Download the archive for your platform from [GitHub Releases](https://github.com/zachgrayio/freehands/releases), extract the entire archive to a private directory, and add it to `PATH`. Keep the executable, workers, `code_modes/`, `optional_code_modes/` and `clang_resources/` directories together. No build tools or external language runtimes are required.

**Source checkout:** Install the prerequisites below, then run `bazel run -c opt //tools/distribution:install`.

### Build from source

Install [Bazelisk](https://github.com/bazelbuild/bazelisk#installation) as `bazel`, plus Git, Bash, curl and a native C/C++ toolchain. Run Bazel from the checkout root. It reads `.bazelversion` and fetches the pinned Blood compiler sources and bootstrap binary, Rust tools and Python. You do not need to install Cargo, OCaml, opam, Node.js or DuckDB separately. The first build fetches the prebuilt [OCaml SDK](../code_modes/ocaml/README.md#build-once) and V8 library.

- **Linux x86-64:** The executable links Wayland client, XCB, xkbcommon, Fontconfig, HarfBuzz and FreeType. Install those runtime libraries even on headless machines. See the [CI package list](../tools/ci/Dockerfile) for Clang, CMake, pkg-config, font and windowing dependencies. *(For a [full-source OCaml SDK build](../bazel/README.md#full-source-build-ocaml-sdk), also install `make`, `patch`, `unzip`, `rsync` and `bubblewrap`.)*
- **macOS:** Install the Xcode command line tools.
- **Windows x64:** Use Git for Windows, Visual Studio C++ tools and the Windows SDK. Review the [SDK and runtime license settings](../bazel/README.md) before building. Close installed copies of Freehands before reinstalling.

The installer runs the same layout and provider verification as release packaging before copying files. On Linux and macOS it installs the bundle into `<root>/lib/freehands` and links `<root>/bin/freehands` (default `--root`: `~/.local`). On Windows it installs directly into `<root>` (default `--root`: `%LOCALAPPDATA%\Programs\Freehands`). Pass `-- --root DIR` to install elsewhere. An install replaces matching files but does not remove previously installed extra providers.

## Sign in

Run `freehands login` to sign in with ChatGPT, or set `OPENAI_API_KEY` outside the checkout. `freehands doctor` checks credentials and model access. If both are configured, Freehands prefers a compatible ChatGPT login. Use `--auth api` or `--auth chatgpt` to require one route.

## Start a session

Run `freehands` in your project directory for the terminal UI (one session per process in your existing terminal), or `freehands --gui` for the [native desktop app](../gui/README.md) (a GPU-rendered window hosting multiple concurrent sessions and workspaces without launching a terminal). Both frontends share the same agent loop, notebooks, context editor and peering.

**Chat starts in [notebook view](code-modes.md#inline-notebook)** on both platforms. Try asking, “Where does this application start?” Click a collapsed cell to read its source and output. Open **Cells** to jump to a step or **Environment** to inspect live bindings. Between turns, select a language from **Ask ▾** to [run a cell yourself](code-modes.md#share-a-repl).

Both chat UIs render Markdown in assistant replies. Ask for a fenced `mermaid` block to see an [inline diagram drawn with text characters](images/mermaid-chat.png). Put the fence at the top level, outside lists and quotes. If the diagram is unsupported, too large or too wide for the window, chat shows its source. Copying the whole reply preserves the Markdown.

Click an HTTP or HTTPS link in chat to open the default browser on the machine running Freehands. Drag to copy text instead.

In a **trusted folder**, click a filename or file link in chat for a full-screen preview. Chat recognizes paths from the `@` file index, including `src/main.rs`, `./src/main.rs` and absolute paths inside the session folder. A filename such as `main.rs` works by itself only if it is unique. The `@` index refreshes on startup, after a turn and when you switch folders. While you complete an `@` mention, it also checks for changes every two seconds. It does not poll while the prompt is idle.

Markdown renders with formatting. Other UTF-8 files up to 1 MiB open with line numbers and syntax highlighting for supported languages. Click a local image link or an inline file preview to fill the viewer pane; use `+`/`-` (or the header controls) to zoom from 25% to 400%, `0` to reset to Fit, `1` for 100% native size, and arrows or scroll to pan when zoomed in. Scroll documents with the wheel, arrows, Page Up or Page Down. Press **Esc** to return to chat. Relative links inside a document resolve from its directory. Previews stay inside the session folder and do not follow symlinks.

In a **trusted folder**, both chat UIs also preview top-level `svg` fences and local Markdown images in assistant replies. Try asking for a chart as a fenced SVG, or ask the agent to show `![Chart](plots/chart.png)`. Paths are relative to the session folder. Freehands accepts PNG, JPEG, WebP and SVG files. It does not fetch remote images or load images referenced inside SVGs. If an SVG exceeds the preview limits or uses turbulence or convolution filters, chat keeps the source or the Markdown caption instead.

Both UIs shrink PNG, JPEG and WebP images to fit, but never enlarge them beyond their original pixel dimensions. Desktop chat renders SVGs at display resolution and renders them again when you resize the window or zoom.

![Desktop chat showing an inline SVG chart of request latency](images/gui-svg.png)

[Terminal chat](images/tui-svg.png) checks for Kitty, Sixel or iTerm2 graphics at startup. Other terminals use colored half-blocks. Set `FREEHANDS_IMAGES=blocks` to force that fallback. Over SSH, chat uses half-blocks without probing so delayed replies cannot reach the prompt. Set `FREEHANDS_IMAGES=probe` to opt into detection over SSH. On the Linux virtual console and under tmux or GNU Screen, chat keeps the text representation.

Set `FREEHANDS_IMAGES=off` to disable previews in both UIs and skip the terminal graphics check.

### Paste images into chat

Copy a screenshot or bitmap, then paste in **Ask** (Ctrl+V, or ⌘V in the macOS desktop app). Each paste inserts a numbered marker at the cursor. Keep typing, move across a marker with ← or →, or remove it with Backspace or Delete. On send, the model receives the images between the corresponding text segments. Typing a label or pasting a file path does **not** attach a file.

The desktop app and compatible graphics terminals show a small preview strip above the draft. In a local terminal, use **Ctrl+V** directly, not the terminal’s paste-text action. If the terminal intercepts that shortcut, configure it to pass Ctrl+V through. Narrow panes, unsupported terminals and `FREEHANDS_IMAGES=off` keep the inline `[Image 1]` labels. Clipboard image reads are disabled over SSH. On Linux, install `wl-paste` (Wayland) or `xclip` (X11) to read clipboard PNGs.

![Two chart previews and their markers in the desktop composer](images/paste-desktop.png)

![Terminal composer with numbered image markers and graphics disabled](images/paste-terminal.png)

Use an image-capable model. Send when the current turn finishes; image drafts cannot be queued or steered. A message can include up to eight images (16 megapixels and 8 MiB per PNG, 24 MiB total after base64 encoding). Sent images are part of the session history. Review screenshots for sensitive information before sending.

| Goal | Command |
|---|---|
| Choose a project in the desktop app | `freehands --gui` |
| Start in classic Chat (toggle with `/notebook`) | `freehands --notebook=false` |
| Continue the latest session in this directory | `freehands -c` |
| Browse saved sessions | `freehands --resume` |
| Fork a session by unique ID prefix | `freehands fork 1bc123` |
| Use only JavaScript | `freehands --tool javascript` |
| Limit Auto to SQL and Bash for one run | `freehands --auto-providers sql,bash` |
| Analyze local data with [SQL](../code_modes/sql/README.md) | `freehands --tool sql` |
| Run one task and exit | `freehands exec "Run the tests"` |
| Read a task from a file and return JSON | `freehands exec --json - < task.txt` |

`exec` saves a session and prints the final answer. `--json` includes the session ID, usage and tool counts. Failures exit nonzero. Use `freehands --help` for CLI commands, `/help` in chat, or see [editor setup](acp.md).

Interactive sessions in the same directory [coordinate edits](peering.md#try-it). To opt in for a one-shot task, use `freehands exec --peer`.

The terminal interface reports whether it is working, finished, failed or waiting for folder trust with the [program status protocol](https://www.superlogical.com/rex/docs/build/program-status) (OSC 7501). Terminals that support it, such as Rex, can show this on background tabs.

With `freehands --tool bash exec`, each command runs in a fresh shell. On Unix, if your environment is already set up, `FREEHANDS_NOTEBOOK_LOGIN=0` skips the startup profile probe and avoids sourcing login profiles for each Bash command. Leave it unset if your commands rely on those profiles. The agent can run a build in the background and read its log in a later call. Background work stops when the task ends, is cancelled or times out. With `--peer`, commands must finish before releasing the workspace.

## Fork a conversation

Right-click a session in the sidebar and choose **Fork session**, or type `/fork` in the current chat. `freehands fork` opens a picker. To send the first message immediately, use `freehands fork 1bc123 "Try a different approach"`.

The fork starts with the saved conversation, context, tool outputs, model and code mode. During an active turn it uses the checkpoint before that turn. The original can keep running. The fork has its own history, usage counters, notebook and undo history. API memory continues from the last completed server response and still requires that response to be available.

**Both sessions edit the same files.** Forking does not create a Git worktree. Deleting the original session does not delete the fork.

## Worktrees and workspace cleanup

Use `/worktree` to move this chat to a new Git checkout or start a separate chat there. Commit changes before merging. Check the destination shown in the picker: it is the branch currently checked out in the primary checkout, not necessarily `main`.

- **Merge and keep checkout** leaves the chat where it is.
- **Merge and return** moves the chat to the primary checkout, then removes the linked checkout, including ignored files. Both branches remain.
- **Remove another checkout without merging** keeps its branch and commits. It does not merge them.

Right-click a workspace in the GUI or select one of its sessions in the terminal's `/resume` browser (Ctrl+A shows all folders). **Delete sessions** (Ctrl+W) trashes all sessions in that folder, even those hidden by a filter. It keeps files, trust and sessions in subfolders. **Delete folder** (Ctrl+F) permanently deletes the directory and its contents, clears trust and trashes sessions in that folder and its subfolders. Review the full path before confirming. Launch Freehands outside the folder you want to delete.

## Shared context

In SELF mode (the default), you and the agent can edit the working transcript without changing the chat history. For example, ask the agent to keep a failing test and its diagnosis but remove the build log.

### Remove one tool result

1. When the agent is idle, open **Context** (`/context`). Select a tool call or its output.
2. Press **Delete**, then **y** to remove the pair or **Esc** to cancel.

In the [latency example](code-modes.md#share-a-repl), removing the route filter and its output leaves the summary in chat. Running `slow.length` in **Code** still returns `2`.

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
  "theme": "phosphor-red",
  "tool": "auto",
  "auto_providers": ["ocaml", "javascript", "sql", "bash"],
  "parallel_reads": 4,
  "advertise_editing": true,
  "peer_claim_wait_ms": 5000
}
```

New sessions default to `auto`. `tool` selects one mode. `auto_providers` is an ordered list of provider IDs, not a single choice. Omit it to use all available bundled providers. Custom providers are opt-in.

In `/settings`, open `auto_providers` and click a checkbox or use ↑/↓ and Space. **Done** (Enter) keeps the field edit in your draft. **Back** (Esc) cancels that edit. **Delete** restores the bundled default.

- **Apply** (Ctrl+S) checks the draft, writes `config.json` and closes settings. **Cancel** (Ctrl+D) closes without writing.
- Provider changes update the current Auto session when it becomes idle. Enabled notebooks keep their bindings and drafts. Disabling a provider closes its notebook. Other open sessions keep their own provider lists; use `/code auto` to reload yours.
- **Estimated cost** is hidden in the chat footer by default. Set `"show_cost": true` to display it beside the context meter. `/usage` still reports usage on request.
- **[Filesystem activity](filesystem-activity.md)** (experimental): launch with `FREEHANDS_FS_ACTIVITY=1` to log helper write paths and watch nearby directories during model turns. Search with `/audit` or the desktop **Audit** tab. Off by default; paths can be sensitive and nearby changes may be unrelated.
- **Ignored files:** In live chat, [declared text edits](peering.md#checkpoints-undo-and-lifecycle) made with notebook write helpers automatically show a read-only diff marked `Ignored`. Shell and build changes get no inline text. Resumed sessions show metadata only.
- **Theme** defaults to Phosphor Red in Blood and Midnight in the Rust reference. A saved theme overrides the default. Changes apply immediately. The default `tool` and `parallel_reads` apply on session open. Restart to load other defaults. A resumed session can have its own [code mode](code-modes.md).

For a single run, use `--auto-providers sql,bash` or set `FREEHANDS_AUTO_PROVIDERS=sql,bash`. This selects Auto without changing your file. While the override is active, editing `auto_providers` changes only the saved default. See [peering](peering.md) before changing edit declarations.

## Steering and request reuse

In the **Ask** draft, press **Ctrl+A** to select all lines. Type or paste to replace the selection; **Esc** keeps the text. **Shift+arrows** extend the selection. **Ctrl+X** cuts it, **Ctrl+U** undoes, **Ctrl+R** redoes, and **Ctrl+Y** inserts the editor’s last cut (not the system clipboard). **Ctrl+W** deletes the previous word. **Ctrl+C** is reserved for interrupting the agent. In the terminal, use your emulator’s paste shortcut. In `/resume`, Ctrl+A switches folder scope instead.

Press **Enter** to send. While the agent works, choose when it should receive your message:

- **Queue** (Enter) waits for the turn to finish. Click **↗** on a queued message to prioritize it or **×** to remove it. Alt+Up recalls the latest pending message into the composer.
- **Steer** (Ctrl+Enter, or Cmd+Enter on macOS) tries to reach the active response. The same button reads **Next step** when live steering is unavailable, including during tool execution. If steering is rejected, the message waits for the next step. If the turn finishes first, it becomes a follow-up.

On Unix, the terminal UI shows **Ctrl+G** instead if it cannot confirm enhanced keyboard support. If Freehands later receives Ctrl+Enter or Cmd+Enter, it updates the hint. You can always use Ctrl+G if the terminal sends plain Enter for both keys. Shift+Enter or Alt+Enter inserts a newline where supported. **Stop** (Esc) interrupts the turn; prioritizing a message does not stop a running command.

ChatGPT login defaults to WebSockets and can fall back to HTTP/2 before submission, never after sending a WebSocket request. `--chatgpt-websocket=false` selects HTTP/2 and uses **Next step** instead of **Steer**.

SELF uses `store: false`. On the same live WebSocket it can send just new input. Editing earlier history or reconnecting sends full history again. Use `--self-continuation=false` to always send full history without disabling steering. Non-loopback custom providers require `--self-continuation=true` to opt in.

## Model connection retries

By default, each model request can reconnect **100 times**, waiting **5 seconds** between attempts. Stop or cancel the turn to interrupt the wait. The limit counts retries after the first attempt, not tool calls; connection and response timeouts are additional.

| `/settings` or `config.json` | Environment override | Default | Range |
|---|---|---:|---:|
| `model_retries` | `FREEHANDS_MODEL_RETRIES` | 100 | 0–10000 |
| `model_retry_delay_ms` | `FREEHANDS_MODEL_RETRY_DELAY_MS` | 5000 | 1–3600000 ms |

Restart to apply saved changes. Set `model_retries` to `0` to disable automatic connection retries. Provider throttling has a [separate budget](acp.md).

If a SELF stream drops, Freehands discards the incomplete response and resends local history, including completed tool results. It does not rerun the tool to recover. Already streamed text may remain visible, and the provider may bill both generations. A stored API response or a live steer cannot safely be reconstructed after submission; review the session before resuming in those cases.

## Development

Use [Bazel](../bazel/README.md#tests-and-benchmarks) from the repository root. The test targets build the workers they need.

```sh
bazel test //...
bazel run //tools/distribution:package -- --check
```

For just the archive, `bazel build -c opt //tools/distribution:archive` writes the platform ZIP or tarball under `bazel-bin/tools/distribution/` using `rules_pkg`.

`--check` extracts the Bazel-built archive and verifies each provider with and without its siblings, without copying the archive to the workspace root. To keep a release archive, use `bazel run -c opt //tools/distribution:package`.
