# Draft: Personal macOS setup with CLIProxyAPI (Claude Opus/Sonnet 5.6)

> **Status:** Draft handoff sketch. Intended to be picked up and fleshed out on a personal MacBook Pro against the machine's actual local `CLIProxyAPI` LaunchAgent and homelab configuration — placeholders below intentionally avoid guessing local ports, paths, hostnames, or model aliases.

## Why CLIProxyAPI

In API-key / custom `--base-url` mode (`--auth api`), Freehands strictly uses the **OpenAI Responses API over WebSockets** (`ws(s)://<base>/responses` sending `response.create` frames) and does not fall back to HTTP SSE or `/chat/completions` (`src/agent/transport/mod.rs`).

[`router-for-me/CLIProxyAPI`](https://github.com/router-for-me/CLIProxyAPI) implements a `/v1/responses` WebSocket handler (`response.create` / `response.append`) and translates requests to Anthropic's Messages API. Backing `CLIProxyAPI` with official **Anthropic API credits** (`claude-api-key`) keeps usage purely as a protocol translator without consumer OAuth token spoofing.

## 1. Build and install (macOS)

From the repository root:

```sh
env -u RUSTUP_TOOLCHAIN cargo xtask install
env -u RUSTUP_TOOLCHAIN sh icons/install.sh
```

Notes:
- Unsetting `RUSTUP_TOOLCHAIN` ensures `rust-toolchain.toml` (Rust `1.100.1`) takes precedence over any shell/global override (e.g. an older pinned toolchain fails to compile `src/shell/monitor/mod.rs`).
- `cargo xtask install` builds and verifies all four code modes (`bash`, `javascript`, `ocaml`, `starlark`) and installs them alongside `freehands` into `~/.cargo/bin`.
- `icons/install.sh` bundles `~/Applications/Freehands.app`.
- **Planned local `mise` tasks:** add `freehands:install` / `freehands:update` in machine-local mise config (`~/.config/mise/config.local.toml`) rather than public dotfiles so private repo URLs stay out of public repos.

## 2. Connect Freehands to CLIProxyAPI

Freehands enforces HTTPS for `--base-url` outside loopback (`localhost`, `127.0.0.1`, `[::1]`; see `src/auth/mod.rs`):

- **Local LaunchAgent:** `http://127.0.0.1:<port>/v1` (loopback HTTP allowed)
- **Homelab cluster endpoint:** `https://<host>/v1` (must be HTTPS; private IPv4 HTTP is rejected by default)

Verify model discovery first (`GET <base>/models`):

```sh
OPENAI_API_KEY="<cliproxyapi-client-key>" \
  freehands doctor --auth api --base-url "<cliproxyapi-base-url>"
```

Launch with an exact Claude 5.6 model ID exposed by `CLIProxyAPI`:

```sh
OPENAI_API_KEY="<cliproxyapi-client-key>" \
  freehands \
    --auth api \
    --base-url "<cliproxyapi-base-url>" \
    --model "<claude-opus-or-sonnet-5.6-id>" \
    --self-continuation=false
```

## 3. Freehands `config.json` defaults

Merge into `~/.freehands/config.json` once exact model IDs from `CLIProxyAPI` are confirmed (keys verified against `src/session/models.rs` and `src/bin/freehands/ui/settings/schema.rs`):

```json
{
  "openai_model": "<claude-opus-or-sonnet-5.6-id>",
  "verbosity": "provider",
  "reasoning_context": "auto",
  "model_overrides": {
    "<claude-opus-5.6-id>": {
      "context_window": 200000
    },
    "<claude-sonnet-5.6-id>": {
      "context_window": 200000
    }
  }
}
```

Adjust `context_window` (and optionally `working_context_window` / `pricing_per_token`) to match the actual Anthropic API limits for each model ID.

## 4. Known limitations

- **Mid-turn steering (`Ctrl+Enter`):** Uses OpenAI's server-side `response.steer` WebSocket event (GPT-6 family only). `CLIProxyAPI` currently handles `response.create` and `response.append`, so live mid-generation steering is unavailable. Ordinary **Enter** (queuing a follow-up for the next step) works normally.
- **Connection-local continuation:** Start with `--self-continuation=false` on non-OpenAI upstreams unless verified stable with `CLIProxyAPI`.

## 5. Personal MBP follow-up checklist

- [ ] Inspect existing local `CLIProxyAPI` LaunchAgent config and homelab k3s endpoint (confirm loopback port vs HTTPS ingress)
- [ ] Configure/verify Anthropic API-key provider entry in `CLIProxyAPI` (no secrets committed)
- [ ] Query `GET /v1/models` (or `freehands doctor`) to capture exact Opus 5.6 / Sonnet 5.6 model IDs
- [ ] Populate `~/.freehands/config.json` (`openai_model`, `verbosity`, `reasoning_context`, `model_overrides`)
- [ ] Add machine-local `mise` tasks (`freehands:install`, `freehands:update`) and a thin `freehands-claude` launcher wrapper pointing at the chosen `CLIProxyAPI` URL + client key
- [ ] Smoke-test `freehands doctor`, an interactive OCaml notebook turn, and `~/Applications/Freehands.app` (`--gui`)
