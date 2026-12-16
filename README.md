# Freehand

A Rust coding assistant for the OpenAI Responses API. Run it from the directory you want to work in. **Bash runs as your user, without a sandbox or a confirmation step.** Declining folder trust skips automatic project instructions and skills. It does not restrict shell access.

![Freehand terminal showing the chat rail, code, composer, command picker and usage meter](docs/slate.svg)

## Start

Install stable Rust and make sure Bash is available on your `PATH`. Build with `cargo build --locked` or install with `cargo install --path . --locked`. The examples use `cargo run --locked --` so no installation is necessary.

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

Local memory sends the full current context by default. To try shorter requests, use `--auth api --memory self --self-continuation` or export `FREEHAND_SELF_CONTINUATION=true`. On the default OpenAI WebSocket endpoint this lets the next request reuse a response cached on the same connection, without enabling storage. The transcript stays local and editable. An edit, reconnect, or unavailable parent requires the full context again. This option does not change ChatGPT HTTP/2, custom endpoints, or `api` memory. It can reduce upload bytes, not necessarily token charges.

| Credentials | Transport | Memory | Enter during generation |
|---|---|---|---|
| API key | Persistent Responses WebSocket | `self` or `api` | Steer the active response. A rejected steer goes to the queue. |
| ChatGPT plan | HTTP/2 with SSE | `self` only | Queue a message for the next tool boundary or a follow-up turn. |

`--auth auto` prefers an available ChatGPT login only for local memory on the default OpenAI endpoint. `--memory api` selects the key, not the plan. An explicit `--auth chatgpt` rejects incompatible settings. A custom `OPENAI_BASE_URL` must support Responses WebSockets for model calls. Do not point it at an endpoint you do not trust with your API key and conversations.

Use `--model` / `OPENAI_MODEL`, `--effort` / `OPENAI_REASONING_EFFORT`, and `--context-window` / `OPENAI_CONTEXT_WINDOW` to override `openai_model`, `reasoning_effort`, and `context_window` in `~/.freehand/config.json`. Choose an available model for your account. The context window sets the meter and compaction budget, not the provider limit. `--home` or `FREEHAND_HOME` changes the data directory. This port does not reuse Python credentials or sessions.

TUI and ACP submissions have no fixed step limit. You can interrupt them. Headless agents default to 1,000 model steps per submission (`Settings::max_turns`). Bash receives the session directory as `FREEHAND_SESSION` and the compatibility alias `ASSISTANT_SESSION`.

### Model budgets and cost estimates

Freehand uses the active model's exact ID, including after `/model` or a resume. It uses a 272,000-token budget for unlisted models, not a claim about their actual capacity. An explicit CLI or environment window takes precedence over a model override, then the global `context_window`, then the built-in budget.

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

## Terminal

- `/theme` opens the theme picker. Use `/theme slate` (default), [`/theme grove`](docs/grove.svg) or [`/theme paper`](docs/paper.svg) to change the palette immediately. This saves the choice in your user config. These previews use the actual terminal renderer with sample data.
- `?` on an empty prompt shows shortcuts. `/` filters commands. `@` completes workspace paths. Use arrows, Tab or Enter. Alt+Enter inserts a newline. Scroll with the mouse wheel, trackpad or PgUp/PgDn. Ctrl+Home jumps to the start. Ctrl+End returns to the latest message and resumes auto-follow. Drag over text to copy the visible selection. Hold Shift for native terminal selection where supported.
- **F3** filters user and assistant messages as you type. Matches are highlighted, including in code. Search is literal and case-insensitive. Use ↑/↓, PgUp/PgDn or the mouse wheel to scroll the results. Esc or F3 restores your draft and scroll position. Search works during a turn and never sends the query to the model.
- `/copy` selects the newest chat message. Up and Down move between user and assistant messages. Enter copies the source Markdown without wrapping, prompts or tool output. Esc cancels. Copying uses the system clipboard on the machine running Freehand.
- Click a Bash row to see the command and recorded result. Click again to hide it. Recognized language tags on fenced code blocks enable syntax highlighting.
- The 🧠 context meter shows whether the session uses a local, editable transcript (`self`) or API-managed history. The bottom row shows the project path and transport. A green dot means the latest request received a response. The time is measured to HTTP/2 headers or the first WebSocket event, not network ping. Click the badge for time to first token (TTFT), total response time and request size.
- Enter during work steers or queues. Up on an empty prompt recalls the newest unsent message. Esc closes the picker first, then interrupts work and restores undelivered input. Ctrl+C interrupts work or closes the picker without clearing your draft. Press Ctrl+C again within three seconds to quit, or Ctrl+Q to quit immediately.
- `/model`, `/effort`, `/thinking`, `/usage`, `/context`, `/resume`, `/reset`, `/mode self`, `/mode api`, `/trust on|off`, `/skills`, `/mcp`, `/help`, `/quit`.
- Turn edits show a three-line preview. Click **Expand** for the complete patch or **Collapse** to return to the preview. `/diff` shows the last turn's changes, or changes since the first prompt in this UI if the last turn made none. `/diff all` uses that baseline. `/diff git` explicitly requests the Git diff. Snapshots cover small UTF-8 files, including new files, and respect ignore rules. They include edits from other processes. They skip files over 512 KiB and stop around 64 MiB or 30,000 files. Resume starts a new snapshot baseline.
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

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Tests use temporary directories, local Bash and loopback servers. They do not use provider credentials. See [design notes](DESIGN.md) for transport decisions, remaining gaps and [the Harbor evaluation](EVAL_RESULTS.md).

## Local context safety

In `self` mode, the model can prune `transcript.json` itself. A pending steer can require a reply containing only tool results. It does not confirm an edit: the previous history remains available for rollback until the provider accepts the updated history.

The transcript includes a usage line after tool batches and completed answers. Elapsed time is wall time since session creation, including idle time and resumes. For older sessions without a start timestamp it begins on first resume.

With the defaults below, the agent also attempts a summary above 255,616 tokens for a 272,000-token window. A provider overflow can trigger one recovery attempt even if the estimate is low. The retry repeats the model request, not the last tool.

To change the defaults for future sessions, set `compaction` in your Freehand `config.json`:

```json
{"compaction":{"enabled":false,"threshold_tokens":null,"reserve_tokens":16384,"keep_recent_tokens":20000}}
```

`enabled` controls earlier rolling summaries only. Set it to `true` with a positive `threshold_tokens` to start sooner. `model_overrides` can override the three budgets by `openai/<model>`. Sessions retain their policy on resume.

Summaries use the current model and incur usage, recorded in `events.jsonl` and included in totals. The session keeps the original in `outputs/compaction-*.json` and retains the UI journal. Summaries are lossy. An indivisible exchange or a failed summary can still leave too much context to send.

### API memory and the context meter

`api` memory chains stored responses with `previous_response_id` and explicitly requests [server-side compaction](https://developers.openai.com/api/docs/guides/compaction/) via `context_management`. The same threshold policy applies (255,616 tokens for a 272,000-token window with the default reserve). Only the server compacts that history. No local summary or replay of the encrypted item is needed. The model and endpoint must support this parameter. A single oversized input can still fail.

The meter uses the last reported `usage.input_tokens` (including cached tokens) divided by the configured window. It is not a live measurement of remaining space. After server compaction, the smaller prompt may only show up on the next response. Cost and input/output totals accumulate independently. In `self` memory, the preflight check also estimates new items since the last measurement; after a local summary the context count is provisional until the next response.
