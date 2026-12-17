# Freehand

A Rust coding assistant for the OpenAI Responses API. Run it from the directory you want to work in. **Bash runs as your user, without a sandbox or a confirmation step.** Declining folder trust skips automatic project instructions and skills. It does not restrict shell access.

## Start

Install stable Rust and a C compiler for the bundled libgit2. Make sure Bash is available on your `PATH`. Build with `cargo build --locked` or install with `cargo install --path . --locked`. The examples use `cargo run --locked --` so no installation is necessary.

```sh
# Choose one route:
cargo run --locked -- login                  # ChatGPT browser login
# Or put OPENAI_API_KEY in .env for the API route.

cargo run --locked --                       # terminal UI, local memory
cargo run --locked -- --auth api             # force an API key, even if logged in
cargo run --locked -- --memory api           # server-managed memory, API key only
cargo run --locked -- -c                     # latest saved session in this directory
cargo run --locked -- --resume ID_PREFIX
cargo run --locked -- doctor                 # live /models request, not a model call
cargo run --locked -- login --logout
cargo run --locked -- acp                    # start the editor agent
```

Freehand reads `.env` then `.env.local` in the user data directory (`~/.freehand` by default), then in the current directory if it is this source checkout or a previously trusted project. Restart after trusting another project to load its files. CLI flags and exported variables take priority. Supported file entries: `OPENAI_API_KEY`, `OPENAI_MODEL`, `OPENAI_REASONING_EFFORT`, `OPENAI_CONTEXT_WINDOW`. The loader does not export these values or let a file redirect the API endpoint. Keep dotenv files private and out of Git. Bash can still read files in the workspace.

With both credentials configured, use `/mode api` for API-key WebSockets and `/mode self` to return to ChatGPT in auto mode. Each switch starts a new session. Use `--auth api --memory self` for WebSockets with editable local history.

Bash commands run one at a time by default. Use `--parallel-reads` to run up to four consecutive read commands from one model response at once. Set a different limit with `--parallel-reads 2` or `FREEHAND_PARALLEL_READS=2`. A write, an unrecognized command, or a transcript operation runs alone. Results stay in request order. This scheduling check does not sandbox Bash or guarantee that a command has no side effects.

Local memory sends the full current context by default. To try shorter requests, use `--auth api --memory self --self-continuation` or export `FREEHAND_SELF_CONTINUATION=true`. On the default OpenAI WebSocket endpoint this lets the next request reuse a response cached on the same connection, without enabling storage. The transcript stays local and editable. An edit, reconnect, or unavailable parent requires the full context again. This option does not change ChatGPT HTTP/2, custom endpoints, or `api` memory. It can reduce upload bytes, not necessarily token charges.

| Credentials | Transport | Memory | Enter during generation |
|---|---|---|---|
| API key | Persistent Responses WebSocket | `self` or `api` | Steer the active response. A rejected steer goes to the queue. |
| ChatGPT plan | HTTP/2 with SSE | `self` only | Queue a message for the next tool boundary or a follow-up turn. |

`--auth auto` prefers an available ChatGPT login only for local memory on the default OpenAI endpoint. `--memory api` selects the key, not the plan. An explicit `--auth chatgpt` rejects incompatible settings. A custom `OPENAI_BASE_URL` must support Responses WebSockets for model calls. Do not point it at an endpoint you do not trust with your API key and conversations.

Use `--model` / `OPENAI_MODEL`, `--effort` / `OPENAI_REASONING_EFFORT`, and `--context-window` / `OPENAI_CONTEXT_WINDOW` to override `openai_model`, `reasoning_effort`, and `context_window` in `~/.freehand/config.json`. Choose an available model for your account. The context window sets the meter and compaction budget, not the provider limit. `--home` or `FREEHAND_HOME` changes the data directory. This port does not reuse Python credentials or sessions.

TUI and ACP submissions have no fixed step limit. You can interrupt them. Headless agents default to 1,000 model steps per submission (`Settings::max_turns`). Bash receives the session directory as `FREEHAND_SESSION` and the compatibility alias `ASSISTANT_SESSION`.

### Model budgets and cost estimates

Freehand uses the active model's exact ID, including after `/model` or a resume. For unlisted models the meter and `api` mode use 272,000 tokens as a default, not a claim about actual capacity. In `self` mode, that display default alone never triggers a local summary. An explicit CLI or environment window takes precedence over a model override, then the global `context_window`, then the built-in budget.

Prices are estimates in USD **per token**, not per million. To set rates for a deployment, add an entry like this to `config.json` (example rates only):

```json
{
  "model_overrides": {
    "my-deployment": {
      "context_window": 400000,
      "pricing_per_token": {"input": 0.000002, "cached_input": 0.0000002, "output": 0.00001}
    }
  }
}
```

A model's `pricing_per_token` overrides a top-level `pricing_per_token`, which overrides the built-in rates. Optional `cache_write` defaults to `input`. Custom rates are flat. Some built-in models use higher rates for the whole request above 272,000 input tokens. Without a known price or provider-reported cost, the session total is unknown. Changes apply when opening a session, not retroactively.

### Automatic workspace peering

Local TUI and ACP sessions automatically discover one another when they use the same resolved working directory and `FREEHAND_HOME`. Open **F2** or run `/peers` to see the other sessions. A drawer labeled **Task** shows the model’s Bash description, not a published plan. Peered models are asked to publish a plan before coordinating edits. A solo session keeps the standard Bash schema until a peer joins. Harbor stays isolated. Peering is independent of `--parallel-reads`.

When peers are present, Bash accepts an `editing` list of workspace-relative paths. Declare both ends of a rename. An omitted or empty list takes no peer reservation, even if the command must run alone within its own session. Freehand still verifies the workspace after the command. Overlapping edits wait up to 5 seconds by default (`FREEHAND_PEER_CLAIM_WAIT_MS=0` fails immediately; maximum 60000). After a conflict, read the affected files again before retrying. The reservation covers execution and checkpoint verification. It cannot stop an external editor or enforce what a shell command actually changes. A crash during an edit can leave the workspace blocked: confirm that child processes have stopped and inspect changes before restarting all participants. Do not delete live IPC resources.

- **F1** shows your public note. **F2** shows a peer's note and reservations. **F3** cycles peers. **F4** searches the chat. `/peers` lists participants.
- Replace `$FREEHAND_SESSION/shared.md` with up to 1,024 bytes of UTF-8 Markdown describing the goal, planned change and assumptions. Clear or delete it to withdraw the note. A resumed session does not republish old text until it changes. Peers receive changes at the tail of the next eligible model request, not in their saved transcripts. Local memory removes departed peers. With `--memory api`, the provider retains previously sent updates; Freehand sends only changes and exit notices.
- Run `freehand peer list`, `freehand peer context <id>` or `freehand peer diff <id>` in the workspace. IDs may be unambiguous prefixes. From a session's Bash, `freehand peer say --to <id> "message"` targets one peer; omit `--to` to broadcast. Delivery is not guaranteed.
- Treat public status, task summaries, notes and diffs as visible to other local sessions and their model providers. Do not put secrets in them. Recent transcript excerpts are off by default. `--peer-share` or `/peers share on` permits a peer to request up to 8 KiB of recent text. `/peers share off` stops future requests, not copies already received.

## Git worktrees

Use `freehand --worktree feat/parser` to start a new TUI session in a linked checkout. Add `--base <ref>` to choose the starting revision. Omit the branch to generate one. ACP also accepts `--worktree`. Use `/worktree` inside an existing session instead of combining the launch flag with `--resume` or `-c`.

From a checkout root, run `/worktree feat/parser` between turns to move the current session. The conversation and Undo checkpoints follow it. Freehand copies verified local edits and restores their originals only after saving the destination and checking both copies. Peer edits stay in the source. Review warnings about staged, shared or uncertain changes. For pre-existing solo edits choose `--move-all`, `--keep-main` (copy without restoring the source), or `--clean` (start from the committed revision). To copy selected ignored files, list patterns such as `.env.local` in `.worktreeinclude`. Do not include secrets unless you intend to copy them.

Commit your changes in the linked checkout and leave both checkouts clean. `/worktree merge` merges into the branch checked out in the main checkout and keeps the linked checkout. `/worktree finish` also moves this session back and removes the checkout. Close other sessions there before finishing. Add `--delete-branch` to request safe branch deletion. If removal fails after the merge, close any open handles and run `/worktree rm feat/parser` from main.

```sh
freehand worktree list
freehand worktree add feat/parser --base HEAD
# After committing in the new checkout, run from main:
freehand worktree finish feat/parser --delete-branch
```

`freehand worktree merge <branch-or-path>` and `freehand worktree rm <branch-or-path>` are also available separately. Worktrees have independent indexes and peer groups. `/resume` and `freehand sessions` include registered sibling checkouts. `-c` and ACP `session/load` still require the exact folder.

## Sessions

`freehand --resume` opens the session browser. In the TUI, `/resume` opens it without the current session. Type to filter by title, folder, model or ID. Use ↑/↓ or PgUp/PgDn to select and Enter to resume. Esc starts a new session at launch or returns to your current session in the TUI.

- **Ctrl+A** toggles between the default scope and all folders. Resuming elsewhere switches the working folder, project trust and `@` file suggestions. The folder must still exist.
- **Ctrl+R** renames the selected session. `/rename <title>` names the current session. Unnamed sessions use the first line of the first user message.
- **Ctrl+D** asks before moving the selected session to `FREEHAND_HOME/trash/` (default **No**). Move its directory back into `sessions/` to restore it. Close a session before managing it from another terminal.
- `/export` writes `freehand-<id>.html` in the working folder. Use `/export notes.md` for Markdown. Exports include recorded messages, commands, output and patches, even after compaction. Review them before sharing.

```sh
freehand -c                              # continue the latest conversation here
freehand --resume ID_PREFIX              # or /resume ID_PREFIX in the TUI
freehand sessions                        # latest 30 in the default scope
freehand sessions list --all --limit 10
freehand sessions export ID_PREFIX       # Markdown to stdout
freehand sessions export ID_PREFIX --html -o chat.html
freehand sessions rm ID_PREFIX           # permanent; -y skips confirmation
```

IDs must be unique across folders. The local management commands need no API credentials. Removing a session does not change workspace files or delete shared Git checkpoints.

## Terminal

- `/theme` opens the theme picker. Use `/theme slate` (default), `/theme grove` or `/theme paper` to change the palette immediately. This saves the choice in your user config.
- `?` on an empty prompt shows shortcuts. `/` filters commands. `@` completes workspace paths. Use arrows, Tab or Enter. Alt+Enter inserts a newline. Ctrl+A selects the entire draft. Ctrl+X cuts the selection to the system clipboard. On macOS, Cmd+A and Cmd+X also work if your terminal forwards them. Scroll with the mouse wheel, trackpad or PgUp/PgDn. Ctrl+Home jumps to the start. Ctrl+End returns to the latest message and resumes auto-follow. Drag over text to copy the visible selection. Hold Shift for native terminal selection where supported.
- While local Bash runs, a yellow `●` and up to 30 columns of the command appear after the project path. During parallel reads, the footer shows one active command at a time. The yellow CPU and green RAM meters above the command show the command tree’s share of total system capacity, not Freehand’s own usage. One fully busy core on an eight-core machine is 12.5%. `—` means no reading yet or unavailable. Narrow terminals shorten the command or hide columns.
- Readings update roughly every 400 ms without elevation. Windows uses job CPU time and member working sets; Linux uses the Bash session in `/proc`; macOS uses the process group. RAM is summed resident memory, so shared pages can count more than once. Sampling can miss short-lived or detached processes. Measurements are not sent to the model or saved in session history.
- **F4** filters user and assistant messages as you type. Matches are highlighted, including in code. Search is literal and case-insensitive. Use ↑/↓, PgUp/PgDn or the mouse wheel to scroll the results. Esc or F4 restores your draft and scroll position. Search works during a turn and never sends the query to the model.
- `/copy` selects the newest chat message. Up and Down move between user and assistant messages. Enter copies the source Markdown without wrapping, prompts or tool output. Esc cancels. Copying uses the system clipboard on the machine running Freehand.
- Each tool description appears above an indented command (e.g. `▸ ls`). Click the command row to preview up to three rows of **Output**. A clipped command has its own **+N lines · Show all** link. Expand the command or output independently, or click the command row again to close both. Recognized language tags on fenced code blocks enable syntax highlighting.
- The circles beside the model show reasoning effort: `●○○○` low, `●●○○` medium, `●●●○` high, `●●●●` xhigh. The right-aligned context label (🧠) shows whether the session uses a local, editable transcript (`self`) or API-managed history. The project path is on the bottom row. The badge at the top right of the input shows the transport and the last measured time to HTTP/2 headers or the first WebSocket event, not network ping. It shows `—ms` until the first response and keeps the last reading between requests. During active redraws, `fps` measures completed Freehand draws over the last second, not the terminal emulator’s refresh rate. Click the badge for time to first token (TTFT), total response time and request size.
- Enter during work steers or queues. Up on an empty prompt recalls the newest unsent message. Esc closes the picker first, then interrupts work and restores undelivered input. Ctrl+C interrupts work or closes the picker without clearing your draft. Press Ctrl+C again within three seconds to quit, or Ctrl+Q to quit immediately.
- `/model`, `/effort`, `/thinking`, `/usage`, `/context`, `/resume`, `/reset`, `/mode self`, `/mode api`, `/trust on|off`, `/skills`, `/mcp`, `/help`, `/quit`.
- A yellow rail shows changes during a command. For a single file it previews three changed lines with **Show more** for the full patch. Multi-file edits start collapsed. The rounded box at the end of a turn shows the net changes. Click a file to expand or collapse its patch. Notifications only trigger live previews; Git compares checkpoints after each command and turn even when notifications are unavailable. Other programs’ edits in the same folder can appear in these comparisons. Resume replays the original patches from the session’s `outputs/`, outside model history.
- `/diff` compares the current workspace with the checkpoint before the last message. `/diff all` starts at the earliest remaining checkpoint. Add a file or folder path to either command to narrow the comparison. `/diff git` compares tracked files with the project’s HEAD instead.
- When idle, click **Undo** on a file to reverse that command’s or turn’s change. `/undo` restores a whole turn. Confirmation defaults to **No**. A successful undo replaces the action with **Rejected** in muted grey. Undoing a command updates the turn’s patch and totals, including after resume. If other edits remain in that file, the turn’s **Undo** applies only to those edits. Freehand keeps later edits when Git can merge them cleanly. File buttons refuse conflicts. `/undo` asks separately before overwriting conflicts and offers to put those files back on the next `/undo` in the same session. A successful undo leaves the conversation intact and notifies the model with the next message.
- The TUI uses bundled libgit2 for ordinary Bash command checkpoints. It still requires the Git CLI for turn snapshots, patches, undo, and fallback when staging needs Git. Sessions in the same folder share a private repository under `FREEHAND_HOME/snapshots/`. This does not change your project’s Git index or branches. Checkpoints can contain untracked files. They respect Git exclusions and skip newly discovered files larger than 1 MiB. Set `FREEHAND_NO_SNAPSHOTS=1` to disable them. They are off in the home directory, filesystem root, folders containing `FREEHAND_HOME`, and on WSL Windows mounts (`FREEHAND_FORCE_SNAPSHOTS=1` overrides the WSL restriction).
- User context: `~/.freehand/AGENTS.md`, `~/.agents/skills`, `~/.freehand/skills`, `~/.freehand/commands/*.md`. Trusted projects also contribute ancestor `AGENTS.md` and `CLAUDE.md`, skills under `.agents`, `.freehand` and `.assistant1`, and prompt commands under `.freehand` and `.assistant1`. Commands substitute `$ARGUMENTS`. Manual skills stay out of automatic discovery. `/trust on|off` starts a fresh session. A prior transcript can still contain previously trusted content.

## Editor integration

Editors that support Agent Client Protocol v1 can launch `freehand acp`. The [editor guide](docs/acp.md) covers JetBrains setup, session replay, cancellation and editor MCP servers. **ACP does not add command approvals or sandboxing.**

## MCP

```sh
freehand mcp list
freehand mcp add docs --url https://example.org/mcp
freehand mcp add local -- my-server --stdio
freehand mcp tools local
freehand mcp call local example '{"arg":1}'
freehand mcp remove local
```

The user config supplies global `mcp_servers`. ACP clients can also supply session-only bindings. Server specs accept `command`, `args`, `env` or `url`, `headers`. Global settings expand `${NAME}` from the environment. Freehand treats editor-supplied values literally. Only configure trusted servers. The model invokes MCP through Bash, not through additional Responses tools. The CLI prints JSON and saves binary content under unique local names.

## Data and validation

The user directory contains plaintext OAuth state and private session data. Protect it like credentials. Under `sessions/<id>/`, `session.json` records settings and usage, `journal.jsonl` records display history, and `events.jsonl` records tool calls and API telemetry. `outputs/` contains full command output. Self-managed sessions also have `transcript.json` and `last_good.json`. Do not publish these files. Removing `OPENAI_API_KEY` from Bash's environment **does not** stop commands from reading other secrets on disk.

### Development checks

For a peering stress run, use `FREEHAND_STRESS_COUNT=16 cargo test --offline --locked --test peer_stress -- --exact concurrent_agents` in Bash. The [integration test](tests/peer_stress/main.rs) launches independent agents with loopback models, not a hosted API. The default is 12 agents. At 16 it also checks that the roster rejects a seventeenth. The full suite includes separate process-kill recovery tests. Run these tests natively on each supported OS; a cross-compile cannot verify IPC recovery.

To benchmark command checkpoints independently of Bash or a model, run `cargo test --release --locked --lib command_checkpoint_speed -- --ignored --nocapture`.

Run `cargo fetch --locked` once on each platform. The [check script](tools/check.sh) runs offline. Full suites prefer [cargo-nextest](https://nexte.st/) when installed and otherwise use `cargo test --locked --offline --all-targets`. CI still uses Cargo. Tests use temporary workspaces, real Git, Bash and loopback servers, not provider credentials.

Choose the smallest check for the work in progress. **Do not run each tier in sequence**: the final check already includes the suite.

| When | Command | Scope |
| --- | --- | --- |
| Iterating | `bash tools/check.sh fast --bin freehand ui::view` | One target and optional test-name filter. Also try `fast --lib session::undo` or `fast --test protocol stored::`. |
| Feature ready | `bash tools/check.sh suite` | All local test targets, once. |
| Before commit | `bash tools/check.sh full` | Formatting, whitespace, strict Clippy and the local suite. |
| Before commit on Windows with WSL | `bash tools/check.sh full Debian` | Instead of `full`: run host and guest checks concurrently, once per platform. Replace `Debian` with your distribution. |

On Windows the host uses `target/windows-check` unless `CARGO_TARGET_DIR` is set. The WSL check uses `$HOME/.cache/freehand-rust-target`. `verify` runs only strict Clippy and the suite on one platform. For performance-sensitive changes, also measure the affected workload separately; see [design notes](DESIGN.md) and [the Harbor evaluation](EVAL_RESULTS.md).

## Local context safety

In `self` mode, the model can prune `transcript.json` itself. A pending steer can require a reply containing only tool results. It does not confirm an edit: the previous history remains available for rollback until the provider accepts the updated history.

The transcript includes a usage line after tool batches and completed answers. Elapsed time is wall time since session creation, including idle time and resumes. For older sessions without a start timestamp it begins on first resume.

By default, `self` mode only attempts a fallback summary when the estimated request exceeds a known window minus the reserve (255,616 tokens for a 272,000-token window). With no known window, it waits for a provider overflow. An overflow can trigger one recovery attempt even if the estimate is low. The retry repeats the model request, not the last tool.

The estimate counts text in the instructions, tool schema and transcript, not JSON keys, IDs, signatures or encrypted reasoning. Images count as about 1,200 tokens each. These estimates are not exact token counts.

To change the defaults for future sessions, set `compaction` in your Freehand `config.json`:

```json
{"compaction":{"enabled":false,"threshold_tokens":null,"reserve_tokens":16384,"keep_recent_tokens":20000}}
```

`enabled` controls optional rolling summaries. Set it to `true` with a positive `threshold_tokens` to start sooner. When enabled, `self` mode saves the last measured input count and estimates only additions if the transcript prefix, model, instructions and tools still match. Otherwise it estimates the whole request. `model_overrides` accepts `openai-responses/<model>` (or the older `openai/<model>`). Sessions retain their policy on resume.

Summaries use the current model, with a separate request for the start of a split task. They incur usage, recorded in `events.jsonl` and included in totals. The session keeps the original in `outputs/compaction-*.json` and retains the UI journal. Summaries are lossy. An indivisible exchange or a failed summary can still leave too much context to send.

### API memory and the context meter

`api` memory chains stored responses with `previous_response_id` and explicitly requests [server-side compaction](https://developers.openai.com/api/docs/guides/compaction/) via `context_management`. The same threshold policy applies (255,616 tokens for a 272,000-token window with the default reserve). Only the server compacts that history. No local summary or replay of the encrypted item is needed. The model and endpoint must support this parameter. A single oversized input can still fail.

The meter uses the last reported `usage.input_tokens` (including cached tokens) divided by the configured window. It is not a live measurement of remaining space. After server compaction, the smaller prompt may only show up on the next response. Cost and input/output totals accumulate independently. If usage is missing the meter keeps the last reported count. Local summary requests count toward totals but do not replace the meter reading.
