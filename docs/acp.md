# Run Freehands in an ACP editor

`freehands acp` serves [Agent Client Protocol v1](https://agentclientprotocol.com/) over standard input and output. Have the editor launch it as a subprocess. It does not listen for ACP network connections. Use `freehands` without `acp` for the terminal interface.

**Use only trusted clients, projects and MCP servers.** Commands run locally as your user. Freehands does not ask the editor for permission or delegate command execution to an editor sandbox. Folder trust controls automatic project instructions and skills, not command permissions. Starting an ACP session never grants folder trust.

## JetBrains AI Chat

1. [Install Freehands](getting-started.md#install) with its bundled providers. A headless install is sufficient. Make sure the editor can find `freehands` on its `PATH` or use an absolute path in `command`.
2. Run `freehands login` separately for ChatGPT, or configure `OPENAI_API_KEY` in the editor process environment or the Freehands home `.env`. There is no interactive login on the ACP connection. The process reads settings at startup, not from each requested project.
3. In AI Chat, open `acp.json` and register the CLI. If you already have an `agent_servers` object, add just the `Freehands` entry to it.

   ```json
   {
     "agent_servers": {
       "Freehands": { "command": "freehands", "args": ["acp"], "env": {} }
     }
   }
   ```

4. Choose **Freehands** in AI Chat and ask it to run `pwd`. Check that the result is the project directory you intended.

The editor uses the configured [code mode](code-modes.md#choose-a-mode), normally Auto. For JavaScript, set `"args": ["--tool", "javascript", "acp"]`. To change the default model, pass `--model` and its ID before `acp`. A loaded session keeps its own model, reasoning effort and memory mode. Do not pass `--resume` or `--continue` to the editor.

## Session lifecycle

An editor can open several sessions over one connection. Sessions in the same working directory and Freehands home participate in [peering](peering.md). Notebook state is private to each session.

### Start and run a turn

- Send `initialize` first. Use `session/new` with an existing absolute `cwd` and `mcpServers` (use `[]` for none). Save the returned `sessionId`.
- For `session/prompt`, send text directly or embed a UTF-8 document. Freehands forwards resource links without opening them. If the model supports images, you can include up to eight per prompt. Encode each PNG, JPEG, WebP or GIF as base64. The journal and local transcript can contain image data and tool output.
- `session/update` streams assistant text, reasoning summaries when available, and tool progress. Command previews are bounded. Finish or cancel a prompt before starting another on that session. Separate sessions can run concurrently.
- After each model response, `session/update` sends `usage_update`. `used` is the latest measured prompt token count, not the session total. `size` matches the harness: the SELF working budget when active, otherwise the full configured window. `used` can exceed this advisory budget. `cost` is the estimated cumulative session cost in USD and is omitted when pricing is unknown.
- `session/cancel` is a notification. Wait for the original prompt's `cancelled` response before continuing. Closing stdin also stops active turns and releases session locks.

### Manage saved sessions

- `session/list` returns up to 50 records, newest first. Optionally filter by absolute `cwd`. Pass `nextCursor` as `cursor` with the same filter for the next page. Without a filter this lists metadata across the Freehands home, including terminal sessions.
- `session/load` replays the journal without executing commands. `session/resume` restores the same state without replaying messages. Both require the full session ID, original working directory and fresh MCP bindings.
- `session/close` cancels a running prompt and releases its lock before replying. `session/set_title` accepts a nonempty single-line title (up to 256 characters) for an idle or closed session. `session/delete` moves a closed session to the Freehands home's `trash/` directory.

### Configuration and connection limits

- New, loaded and resumed sessions return `configOptions`. Use `session/set_config_option` with `sessionId`, `configId` (`model` or `effort`) and an advertised `value` between turns. Model choices come from the bundled catalog, configured overrides and current selection, not account discovery. Changing memory storage requires a fresh session; it is not an ACP agent mode.
- `auth/status` reports local credential configuration, not remote validity. It does not refresh tokens or send credentials to the editor. Login and logout remain CLI operations. The frontend does not advertise agent modes, experimental forking or slash commands.

The connection supports 64 open sessions, up to 64 editor MCP servers per session and newline-delimited JSON-RPC frames up to 16 MiB on input. Keep reading notifications during requests. The writer reserves capacity for replies. Under pressure it skips intermediate tool previews and slows the producing turn. A stalled update can cancel that turn. A blocked write lasting 10 seconds or an exhausted reply queue can disconnect the editor.

## Reviewing file changes

A code mode call starts as `execute`. After the call finishes, Freehands sends a `tool_call_update` with the same ID, output and exit status. For verified workspace edits, the update also carries absolute `locations`, `kind: edit` (or `delete` for a deletion-only command) and native `diff` content. New files omit `oldText`; deletions have empty `newText`. The editor chooses how to display the changes.

`session/load` reads the original before/after snapshots, not the current working files. Older journal entries without snapshot references remain output-only. Snapshot exclusions and `FREEHANDS_NO_SNAPSHOTS` apply. For each command, Freehands reports up to 128 paths and includes UTF-8 text up to 512 KiB per version and 2 MiB total. Binary and oversized versions get a location and explanation instead of partial text.

Deliberate changes to individually declared, Git-ignored files appear as tool locations with an explanation, including on `session/load`. The tracker checks file metadata only. It does not read ignored contents into a diff or save them for Undo. Code that reads an ignored file can still expose its contents in tool output.

Clients advertising `clientCapabilities.session.notices: {}` during `initialize` can also receive live informational `notice` updates:

- Changes to a peer's public `outbox.md` and a list of verified file names per completed peer prompt, even while the editor session is idle.
- External changes identified by the local prompt's final workspace comparison. This is not a continuous filesystem watcher.

These notices are not tool calls, assistant messages or conversation history. They never include a peer's prompt or patch, and are not replayed on load. A client without notice support still receives its own native tool diffs.

## Reconnecting an editor

An idle session can be resumed or loaded again on the same connection. Reuse the original `cwd`, full UUID and equivalent MCP bindings. `session/resume` keeps the editor's existing history; `session/load` replays the journal. To change MCP servers or credentials, first close the session and wait for the reply. Repeated closes and deletes of missing sessions succeed. Close an active session before deleting it.

When an IDE starts a replacement process, Freehands retries **only lock contention** for up to three seconds. It never takes over a live writer. There is no need to delete `session.lock` or sign in again. For JetBrains, use **Get ACP Logs** as described in the [AI Assistant documentation](https://www.jetbrains.com/help/ai-assistant/acp.html) and check the method and error code. Redact tokens, headers, environment variables and private chat content before sharing logs.

| Error | Meaning and next step |
| --- | --- |
| `1001` | Session busy on this connection. Finish or cancel the current operation before reopening. |
| `1002` | Too many sessions or requests. Close unused sessions or wait for pending requests. |
| `1003` | Another process owns the session. Close that instance and retry. |
| `-32002` | Session missing or not active for this operation. Check `data.sessionId` against `session/list` and load or resume it before prompting. |
| `-32602` | Invalid parameters. Check the full ID, original project folder and MCP configuration. |

The positive codes are Freehands-specific. [ACP v1](https://agentclientprotocol.com/protocol/v1/error) reserves `-32000` for authentication, not session ownership.

## Interrupted model connections

If `session/prompt` returns `-32603` with **Model connection interrupted**, check the files and tool results before sending a follow-up prompt in the same session. A disconnect does not imply that credentials expired or that completed work was rolled back. The local `events.jsonl` records the request phase, size, socket timing and, when available, the numeric WebSocket close code.

Model requests and summaries use [configurable connection retries](getting-started.md#model-connection-retries) (100 retries, 5 seconds apart by default). `session/cancel` interrupts backoff. A lost SELF stream can be regenerated from local history, even before the first event. Stored submissions, steering, explicit submission timeouts and permanent errors are not replayed on disconnect. Explicit transient rejections (429 or 5xx) retain a separate two-retry, 60-second window and respect `Retry-After`.

## Editor MCP servers

Give each entry in `mcpServers` a unique `name` that is not already in your global configuration. The other fields depend on how Freehands connects:

- **Streamable HTTP:** Set `type` to `"http"` and supply the endpoint in `url`. Put request headers in `headers`. Freehands cannot connect to a standalone SSE endpoint.
- **Standard I/O:** Specify the executable in `command`, its arguments in `args` and its environment variables in `env`.

For both `headers` and `env`, send an array of objects with string fields `name` and `value`. Use `[]` when there are no entries.

The agent invokes `freehands mcp tools SERVER` and `freehands mcp call SERVER TOOL JSON` through the selected code mode. Freehands gives the model server names, not the client's connection settings. A short-lived authenticated loopback bridge connects these CLI calls to the session's reusable rmcp clients. Overlapping calls to one server fail rather than queue. The broker times out calls after 110 seconds.

Client settings stay in memory and are literal, without `${NAME}` expansion. Previously bound names remain reserved on disk so a missing binding cannot silently select a global server. Supply fresh bindings on every load. **Tool results are not redacted:** a server that prints credentials can expose them to the model and session history.

## Run the ACP integration tests

Run `bazel test //tests:acp` (append `_windows` on Windows). The suite starts the real CLI with temporary homes and loopback model and MCP fixtures. These offline tests do not exercise a live IDE or account.
