# Claude via CLIProxyAPI

Freehands does not support Anthropic natively yet. With an API key or a custom `--base-url`, it speaks only the OpenAI Responses API over WebSockets. [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) accepts those requests locally and translates them to Anthropic's Messages API.

This guide uses an **Anthropic API key**, billed to your Anthropic API account. It does not cover Claude subscription (OAuth) logins.

Tested on macOS with Claude Opus 5.6 on CLIProxyAPI 8.1.36, and with Claude Opus 5.5 and Claude Sonnet 5.6 on earlier releases.

> **Costs:** You pay per token, and long sessions depend on prompt caching to stay affordable. In a short Opus 5.6 task with seven model calls, 77% of input came from the cache. Running several [peers](peering.md) in one checkout likely causes more cache misses. For long sessions, watch **write amortization** in the [Claude Console](https://platform.claude.com/), not the cache read ratio, which ignores writes.

## 1. Install

[Install Freehands](getting-started.md#install), then CLIProxyAPI:

```sh
brew install cliproxyapi
```

Use CLIProxyAPI **8.1.36 or newer**. Earlier releases can reject Claude 5.6 requests partway through a session. If Homebrew still has an older version, download a [release build](https://github.com/router-for-me/CLIProxyAPI/releases).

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
```

`cloak.mode: never` stops the proxy from presenting Freehands as Claude Code.

Older configs spell `api-keys.claude` as `claude-api-key`. Set `host` explicitly: the default listens on all interfaces. Keep this file out of version control.

Start the proxy:

```sh
brew services start cliproxyapi
```

For a release build, run `./cli-proxy-api -config <path-to-config>` instead.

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

- **``Invalid `signature` in `thinking` block`` or "bound to a different conversation":** Upgrade CLIProxyAPI to 8.1.36 or newer.
- **`WebSocket closed` on the first message:** Check that `/models` lists the exact model ID. `freehands doctor` can pass even when the selected model is missing. If a recent model is missing, upgrade CLIProxyAPI and do not start it with `-local-model`, which limits it to the catalog built into the binary.
- **Steering:** Queue follow-ups with **Enter**. CLIProxyAPI supports mid-turn steering (**Ctrl+Enter**) only for Codex upstreams.
- **Response reuse:** No flag is needed on loopback. For a remote proxy, reuse is off unless you pass `--self-continuation=true`. See [request reuse](getting-started.md#steering-and-request-reuse).
