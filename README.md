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

## Model settings

No configuration file is required. Freehand bundles [model defaults](src/session/models.json) in the binary. Normal SELF and API turns request low text verbosity on most supported models, leave reasoning context to the provider, and do not request reasoning summaries. These settings do not change reasoning effort, encrypted reasoning replay or separate compaction requests.

To customize, merge these optional fields into `~/.freehand/config.json` (or `$FREEHAND_HOME/config.json`) and open or resume a session:

```json
{
  "verbosity": "low",
  "reasoning_context": "auto",
  "model_overrides": {
    "gpt-6.3-astra": { "reasoning_context": "all_turns" },
    "gpt-6.2-astra": { "verbosity": "medium" }
  }
}
```

- `verbosity`: `low`, `medium`, `high`, or `provider` (omit the field). `auto` is an alias for `provider`.
- `reasoning_context`: `auto` (omit the field), `current_turn`, or `all_turns`. This controls which retained reasoning items the provider can use, not transcript storage.
- Each field resolves independently: exact model override → global setting → bundled model default → provider default. Global request preferences apply only to models listing that field in the catalog. For a compatible custom model, opt in with its exact ID in `model_overrides`. To leave both options to the provider, set `verbosity` to `provider` and `reasoning_context` to `auto` without per-model preferences.

`context_window` and `pricing_per_token` overrides still use tokens and USD **per token**. Bundled rates use USD **per million** and switch the entire request to long rates only above the listed input threshold. [Astra 6.3](https://developers.openai.com/api/docs/models/gpt-6.3-astra) has 1,050,000 total context tokens and a 922,000 input limit; the 272,000 pricing boundary is not its context window. Set a smaller `context_window` for deployments with tighter limits.

### Context bar

The bottom-right bar shows the last measured input against the **full configured window**. The amber `┃` marks the **advisory SELF working budget**. On Astra, SELF sees `context 245000 / 250000 working tokens` in its normal resource line while the bar still uses the full window. This changes only the denominator and label, not the system prompt, and adds no cleanup instructions or extra requests. The model can exceed the budget. Neither this marker nor automatic compaction guarantees a request stays below the 272,000-token pricing boundary.

Click the bar or press **F6**. Use Tab to switch fields, Delete to restore a default, Enter to save when idle, or Esc to cancel. Changes apply to the current model and are saved under `model_overrides` in `config.json`:

```json
{
  "model_overrides": {
    "gpt-6.3-astra": { "working_context_window": 250000, "auto_compact_tokens": 265000 }
  }
}
```

`working_context_window: 0` restores full-window feedback; API mode always uses full-window feedback. The 265,000 `auto_compact_tokens` value above is **opt-in**. It requests earlier automatic summarization (provider compaction in API mode) without raising an existing safety limit. Leave it unset to keep the normal policy. When no working budget applies below the effective compaction threshold, the marker shows an explicit auto limit instead.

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
