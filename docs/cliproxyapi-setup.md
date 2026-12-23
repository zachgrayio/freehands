# Claude via CLIProxyAPI

Freehands does not support Anthropic natively yet. With an API key or a custom `--base-url`, it speaks only the OpenAI Responses API over WebSockets. [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) accepts those requests locally and translates them to Anthropic's Messages API.

This guide uses an **Anthropic API key**, billed to your Anthropic API account. It does not cover Claude subscription (OAuth) logins.

Tested on macOS with CLIProxyAPI 8.1.33, mostly with Claude Opus 5.5, plus lighter use of Claude Opus 5.6 and Claude Sonnet 5.6.

> **Cost warning:** Long sessions currently get little benefit from prompt caching. Freehands adds a status message after each tool turn, and CLIProxyAPI moves it into the system prompt ahead of the conversation, so most of the conversation is written to the cache again instead of read. In one day of testing, only 7% of Claude Opus 5.5 input came from the cache. Keep sessions short and watch **write amortization** in the [Claude Console](https://platform.claude.com/), not the cache read ratio, which ignores writes.

## 1. Install

[Install Freehands](getting-started.md#install), then CLIProxyAPI:

```sh
brew install cliproxyapi
```

## 2. Configure the proxy

Create an [Anthropic API key](https://platform.claude.com/settings/keys) and choose a separate client key for Freehands to use. Homebrew reads the config from `$(brew --prefix)/etc/cliproxyapi.conf`. In the v8 format, the relevant settings are:

```yaml
config-version: 8
server:
  host: "127.0.0.1"
  port: 8317
access:
  api-keys: ["<local-client-key>"]
api-keys:
  claude:
    - name: anthropic
      keys:
        - api-key: "<anthropic-api-key>"
          cloak:
            mode: "never"
requests:
  payload:
    default:
      - models:
          - name: "claude-opus-5-6*"
            protocol: "claude"
            match: [{ "thinking.type": "adaptive" }]
          - name: "claude-sonnet-5-6*"
            protocol: "claude"
            match: [{ "thinking.type": "adaptive" }]
        params:
          "thinking.block_binding.prefix_mismatch_behavior": "drop_block"
```

- `cloak.mode: never` stops the proxy from presenting Freehands as Claude Code.
- The `requests` rule prevents a 400 error when the system prompt changes during a session, which the status messages described above cause. Claude loses the affected reasoning blocks. Remove the rule once your CLIProxyAPI release includes [#9248](https://github.com/router-for-me/CLIProxyAPI/pull/9248).

Older configs spell `api-keys.claude` as `claude-api-key`. Set `host` explicitly: the default listens on all interfaces. Keep this file out of version control.

Start the proxy:

```sh
brew services start cliproxyapi
```

## 3. Connect Freehands

Give Freehands the local client key, not the Anthropic key:

```sh
export OPENAI_API_KEY="<local-client-key>"
export OPENAI_BASE_URL="http://127.0.0.1:8317/v1"

curl -s -H "Authorization: Bearer $OPENAI_API_KEY" "$OPENAI_BASE_URL/models"
freehands doctor --auth api
freehands --auth api --model claude-opus-5-6
```

Use a model ID from the `/models` response, such as `claude-opus-5-5`, `claude-opus-5-6` or `claude-sonnet-5-6`. `--auth api` prevents Freehands from choosing a saved ChatGPT login.

For a proxy on another machine, use an HTTPS URL. Freehands accepts plain HTTP only on loopback by default.

## 4. Set defaults (optional)

Freehands has no bundled context limits or prices for Claude models. Merge the limits into `~/.freehands/config.json`:

```json
{
  "openai_model": "claude-opus-5-6",
  "model_overrides": {
    "claude-opus-5-5": { "context_window": 1000000 },
    "claude-opus-5-6": { "context_window": 1000000 },
    "claude-sonnet-5-6": { "context_window": 1000000 }
  }
}
```

To see cost estimates, add `pricing_per_token`. See [model settings](models.md#context-limits-and-pricing) for the other fields. `verbosity` and `reasoning_context` need no changes: Freehands omits them for models it does not know.

## Troubleshooting

- **``Invalid `signature` in `thinking` block``:** Add the `requests` rule from [step 2](#2-configure-the-proxy).
- **`WebSocket closed` on the first message:** Check that `/models` lists the exact model ID. `freehands doctor` can pass even when the selected model is missing. If a recent model is missing, upgrade CLIProxyAPI and do not start it with `-local-model`, which limits it to the catalog built into the binary.
- **Steering:** Queue follow-ups with **Enter**. CLIProxyAPI supports mid-turn steering (**Ctrl+Enter**) only for Codex upstreams.
- **Response reuse:** No flag is needed on loopback. For a remote proxy, reuse is off unless you pass `--self-continuation=true`. See [request reuse](getting-started.md#steering-and-request-reuse).
