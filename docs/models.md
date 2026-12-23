# Model settings

New sessions default to `gpt-6.3-astra` with `medium` reasoning effort. To change the model or effort for a launch:

```sh
freehands --model gpt-6.3-astra --effort high
```

For a persistent default, use `openai_model` and `reasoning_effort` in [settings](getting-started.md#settings). The corresponding environment variables are `OPENAI_MODEL` and `OPENAI_REASONING_EFFORT`. Command-line values take precedence over environment variables, then file settings. Supported effort levels depend on the provider and model.

## Request preferences

No configuration file is required. Freehands bundles [model defaults](../src/session/models.json) in the binary. Normal SELF and API turns request low text verbosity on most supported models and do not request reasoning summaries. `gpt-6.3-astra` requests `all_turns` reasoning context by default. Other models leave reasoning context to the provider. These settings do not change reasoning effort, encrypted reasoning replay or separate compaction requests.

To customize, merge these optional fields into `~/.freehands/config.json` (or `$FREEHANDS_HOME/config.json`) and open or resume a session:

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

- `verbosity`: `low`, `medium`, `high`, or `provider` (omit from the request). `auto` is an alias for `provider`.
- `reasoning_context`: `auto` (omit from the request), `current_turn`, or `all_turns`. This controls which retained reasoning items the provider can use, not transcript storage.

Freehands resolves each field independently. An exact model override takes precedence over a global setting, followed by the bundled model default and finally the provider default. Global preferences apply only to models that list the field in the catalog. For a compatible custom model, use its exact ID in `model_overrides`.

To leave both options to the provider, set `verbosity` to `provider` and `reasoning_context` to `auto` without per-model preferences.

## Prompt cache lifetime

By default, the provider or proxy decides how long a prompt stays cached. For Claude, that is usually five minutes, so a longer pause means paying to write the whole conversation again. To keep it for an hour, set `prompt_cache_ttl` for the exact model ID:

```json
{
  "model_overrides": {
    "claude-opus-5-6": { "prompt_cache_ttl": "1h" }
  }
}
```

- `5m`: Anthropic charges 1.25x the input price to write the cache.
- `1h`: 2x to write. Worth it for long conversations with pauses of 5 to 60 minutes. Short or uninterrupted sessions cost more.

Leave it unset to send nothing. This currently affects only SELF requests to Claude models on a custom base URL. CLIProxyAPI reports cache writes as ordinary input, so cost estimates through it read low.

Once a lifetime you set has passed, the next message pays to write the whole history again. Freehands first shortens old tool outputs over 2,000 characters, if that removes at least 10,000 estimated tokens. It keeps your messages, the agent's replies and the most recent work intact. Each shortened output points to its full text in the session's `outputs/` folder. If the provider rejects the shorter history, Freehands restores the original. Set `"trim_expired_context": false` in `config.json` to turn this off. It never applies to a model without `prompt_cache_ttl`, because the lifetime is then unknown. Changing the lifetime does not affect a cache that is already written.

## Context limits and pricing

These values serve different purposes. The [Astra 6.3](https://developers.openai.com/api/docs/models/gpt-6.3-astra) entry illustrates the distinction:

| Setting | Tokens | Meaning |
|---|---:|---|
| `context_window` | 1,050,000 | Full context window. Set a smaller value for a deployment with a tighter limit. |
| `max_input_tokens` | 922,000 | Model input limit in the bundled catalog. |
| `working_context_window` | 250,000 | Advisory budget shown to the agent in SELF mode. |
| `long_context.above_input_tokens` | 272,000 | Above this input count, the cost estimate uses long-context rates for the entire request. |

The catalog quotes USD **per million tokens**. A `pricing_per_token` override takes USD **per token**. Cost estimates do not measure subscription charges.

## Context bar

The bottom-right bar shows the last measured input against the **full configured window**. The amber marker shows the **advisory SELF working budget**. For example, with 245,000 input tokens on Astra 6.3, the model sees `context 245000 / 250000 working tokens` while the bar uses 1,050,000 as the denominator. The model can exceed the budget. Neither this marker nor automatic compaction guarantees a request stays below the 272,000-token pricing boundary.

Click the bar or press **F6**. Use Tab to switch fields, Delete to restore a default, Enter to save when idle, or Esc to cancel. Changes apply to the current model and are saved under `model_overrides` in `config.json`:

```json
{
  "model_overrides": {
    "gpt-6.3-astra": { "working_context_window": 250000, "auto_compact_tokens": 265000 }
  }
}
```

`working_context_window: 0` restores full-window feedback; API mode always uses full-window feedback. The 265,000 `auto_compact_tokens` value above is **opt-in**. It requests earlier automatic summarization (provider compaction in API mode) without raising an existing safety limit. Leave it unset to keep the normal policy. When no working budget applies below the effective compaction threshold, the marker shows an explicit auto limit instead.
