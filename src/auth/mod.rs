//! Provider settings, route selection and model discovery.
mod login;
mod refresh;
#[cfg(test)]
mod rotation_tests;

use crate::{session::Mode, storage::try_lock};
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
pub(crate) use refresh::{Credentials, refresh_reason};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, time::Duration};

/// Default OpenAI Responses API base URL.
pub const BASE: &str = "https://api.openai.com/v1";
const ISSUER: &str = "https://auth.openai.com";
const PLAN: &str = "chatgpt.tokens.use.direct";
/// Authentication mode selecting between ChatGPT sign-in and API-key credentials.
#[non_exhaustive]
#[derive(Clone, Copy, clap::ValueEnum, PartialEq)]
pub enum Auth {
    /// Prefer saved ChatGPT sign-in when compatible, otherwise fall back to an API key.
    Auto,
    /// Require an OpenAI API key over WebSockets.
    Api,
    /// Require a saved ChatGPT browser login.
    Chatgpt,
}
/// Shared provider settings, credentials configuration, and HTTP connection pool.
#[derive(Clone)]
pub struct Settings {
    /// Freehands user data directory (e.g. `~/.freehands`).
    pub home: PathBuf,
    /// Normalized OpenAI-compatible API base URL without a trailing slash.
    pub base: String,
    /// Selected authentication route policy.
    pub auth: Auth,
    /// Optional API key for key-authenticated WebSocket requests.
    pub key: Option<String>,
    /// Shared HTTP/2-capable client pool for model and auth requests.
    pub http: Client,
    rotations: tokio_util::task::TaskTracker,
    /// Explicit override, otherwise use the active session model's window.
    pub context_window: Option<u64>,
    /// Omit interactive tool descriptions and use the compact prompt for solo exec.
    pub headless: bool,
    /// Model steps per submission. Interactive frontends remove the headless cap.
    pub max_turns: Option<std::num::NonZeroU64>,
    /// Maximum connection retries per model request (zero disables reconnects).
    pub model_retries: u32,
    /// Fixed, cancellation-aware backoff between model connection attempts.
    pub model_retry_delay: Duration,
    /// Use WebSockets for ChatGPT steering even without incremental history.
    pub chatgpt_websocket: bool,
    /// Allow connection-local SELF continuation on OpenAI and loopback proxy endpoints.
    pub self_continuation: bool,
    /// Explicitly permit continuation on other compatible providers.
    pub custom_continuation: bool,
    /// Provider or auto selection. Library clients prefer stateless providers.
    pub tool: crate::shell::ToolMode,
    /// Per-launch Auto provider list, independent of the saved configuration.
    pub auto_providers_override: Option<Vec<crate::shell::ToolMode>>,
    // Prepared at session open or explicit reload, never from a transcript.
    pub(crate) auto: crate::shell::AutoProviders,
    /// Maximum simultaneous read commands per batch (one disables parallelism).
    pub max_parallel_reads: usize,
    /// Coordinate local sessions that call `Agent::join_workspace` (enabled by default).
    pub peering: bool,
    /// Offer the optional write-intent field to workspace sessions.
    pub advertise_editing: bool,
    /// Allow explicit peer requests for recent excerpts.
    pub peer_share: bool,
    /// Maximum reservation wait.
    pub peer_wait: std::time::Duration,
    #[cfg(test)]
    test_origin: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Login {
    client_id: String,
    access_token: String,
    refresh_token: String,
    expires_at: u64,
}
#[derive(Deserialize)]
struct Token {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    id_token: Option<String>,
    scope: Option<String>,
}

const FINITE: Duration = Duration::from_secs(30);

pub(crate) async fn read_body(mut r: reqwest::Response, limit: usize) -> Result<Bytes> {
    // Keep the network buffer for single-chunk responses. Only allocate
    // contiguous storage if the JSON document spans multiple chunks.
    let Some(first) = r.chunk().await? else {
        return Ok(Bytes::new());
    };
    ensure!(first.len() <= limit, "Response exceeds size limit");
    let Some(second) = r.chunk().await? else {
        return Ok(first);
    };
    ensure!(
        second.len() <= limit - first.len(),
        "Response exceeds size limit"
    );
    let mut body = BytesMut::with_capacity(first.len() + second.len());
    body.extend_from_slice(&first);
    body.extend_from_slice(&second);
    drop((first, second));
    while let Some(chunk) = r.chunk().await? {
        ensure!(
            chunk.len() <= limit - body.len(),
            "Response exceeds size limit"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body.freeze())
}

impl Settings {
    /// Call after stopping all producers of new credential requests.
    pub async fn finish_rotations(&self) {
        self.rotations.close();
        self.rotations.wait().await;
    }
    /// Create settings, ensure the home directory exists, and validate the endpoint URL.
    pub fn new(home: PathBuf, base: String, auth: Auth, key: Option<String>) -> Result<Self> {
        Self::with_private_http(home, base, auth, key, false)
    }
    /// Opt into HTTP for API proxies at literal private IPv4 addresses only.
    /// Use a scoped token, never a provider key, on such a network.
    pub fn with_private_http(
        home: PathBuf,
        base: String,
        auth: Auth,
        key: Option<String>,
        allow: bool,
    ) -> Result<Self> {
        let mut directory = std::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(&home)?;
        let http = crate::agent::http_builder().build()?;
        let base = base.trim_end_matches('/').to_owned();
        let url = Url::parse(&base)?;
        let private = allow
            && auth == Auth::Api
            && url
                .host_str()
                .and_then(|s| s.parse::<std::net::Ipv4Addr>().ok())
                .is_some_and(|ip| ip.is_private());
        ensure!(
            url.scheme() == "https"
                || (url.scheme() == "http"
                    && (private
                        || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))),
            "Use HTTPS outside loopback"
        );
        let tool = crate::shell::ToolMode::command_mode();
        Ok(Self {
            home,
            base,
            auth,
            key: key.filter(|s| !s.is_empty()),
            context_window: None,
            headless: false,
            max_turns: std::num::NonZeroU64::new(1_000),
            model_retries: 100,
            model_retry_delay: Duration::from_secs(5),
            chatgpt_websocket: true,
            self_continuation: true,
            custom_continuation: false,
            max_parallel_reads: tool.default_parallel_reads(),
            peering: true,
            tool,
            auto_providers_override: None,
            auto: Default::default(),
            advertise_editing: true,
            peer_share: false,
            peer_wait: std::time::Duration::from_secs(5),
            http,
            rotations: Default::default(),
            #[cfg(test)]
            test_origin: None,
        })
    }
    /// Prepare an auto session before creating its runner. Single-provider
    /// sessions continue to register just their selected provider.
    pub async fn prepare_auto(&mut self) -> Result<()> {
        self.auto = if self.tool.is_auto() {
            self.resolve_auto(false).await?
        } else {
            Default::default()
        };
        Ok(())
    }
    /// Providers skipped for the current Auto selection, for local diagnostics only.
    pub fn auto_failures(&self) -> &[String] {
        &self.auto.failures
    }
    pub(crate) async fn resolve_auto(&self, strict: bool) -> Result<crate::shell::AutoProviders> {
        let candidates = match &self.auto_providers_override {
            Some(list) => Some(list.clone()),
            None => serde_json::from_value::<Option<Vec<_>>>(
                crate::config(&self.home)?["auto_providers"].clone(),
            )
            .context("Expected auto_providers to be an array of provider IDs")?,
        };
        crate::shell::ToolMode::auto_providers(
            &self.home,
            candidates,
            strict || self.auto_providers_override.is_some(),
        )
        .await
    }
    /// Active provider IDs in model tool order.
    pub fn providers(&self) -> &[crate::shell::ToolMode] {
        if self.tool.is_auto() {
            &self.auto.enabled
        } else {
            std::slice::from_ref(&self.tool)
        }
    }
    /// The explicit HTTP/2 opt-out takes precedence over SELF continuation.
    pub fn chatgpt_uses_websocket(&self) -> bool {
        self.chatgpt_websocket
    }
    /// Return whether requests in `mode` should route through the ChatGPT plan gateway.
    pub fn plan(&self, mode: Mode) -> Result<bool> {
        let eligible = mode == Mode::Local && self.base == BASE;
        if self.auth == Auth::Chatgpt {
            ensure!(
                eligible,
                "ChatGPT requires memory=self and the default OpenAI endpoint"
            );
            return Ok(true);
        }
        Ok(eligible && self.auth == Auth::Auto && self.home.join("auth.json").is_file())
    }
    /// Asynchronous counterpart to [`Settings::plan`].
    pub async fn plan_async(&self, mode: Mode) -> Result<bool> {
        if self.auth == Auth::Auto && mode == Mode::Local && self.base == BASE {
            return Ok(tokio::fs::metadata(self.home.join("auth.json"))
                .await
                .is_ok_and(|m| m.is_file()));
        }
        self.plan(mode)
    }
    #[cfg(test)]
    pub(crate) fn loopback(&mut self, url: String) {
        self.test_origin = Some(url);
    }
    pub(crate) fn endpoint(&self, base: &str, path: &str) -> String {
        #[cfg(test)]
        let base = self.test_origin.as_deref().unwrap_or(base);
        format!("{base}/{path}")
    }
    async fn exchange(&self, form: &[(&str, &str)]) -> Result<Token> {
        let response = self
            .http
            .post(self.endpoint(ISSUER, "api/accounts/oauth/token"))
            .timeout(FINITE)
            .form(form)
            .send()
            .await?
            .error_for_status()?;
        let t: Token = serde_json::from_slice(&read_body(response, 1 << 20).await?)?;
        if let Some(s) = &t.scope {
            ensure!(
                s.split_whitespace().any(|x| x == PLAN),
                "ChatGPT plan usage not granted"
            )
        };
        Ok(t)
    }
    async fn guard(&self) -> Result<std::fs::File> {
        let path = self.home.join("auth.lock");
        tokio::time::timeout(FINITE, async {
            loop {
                let path = path.clone();
                if let Some(f) = tokio::task::spawn_blocking(move || try_lock(&path)).await?? {
                    return Ok(f);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .context("Timed out locking login")?
    }

    /// Fetch the list of visible model identifiers available for the active route.
    pub async fn models(&self, mode: Mode) -> Result<Vec<String>> {
        let mut credentials = self.credentials(mode, None).await?;
        let mut retried = false;
        let data: Value = loop {
            let response = self
                .http
                .get(self.endpoint(&self.base, "models"))
                .timeout(FINITE)
                .bearer_auth(&credentials.token)
                .send()
                .await?;
            if response.status().is_success() {
                let data = read_body(response, 4 << 20).await?;
                break crate::runtime::cpu(move || serde_json::from_slice(&data)).await??;
            }
            let status = response.status();
            if credentials.plan
                && !retried
                && refresh_reason(
                    status.as_u16(),
                    &String::from_utf8_lossy(&read_body(response, 64 << 10).await?),
                )
                .is_some()
            {
                credentials = self.credentials(mode, Some(&credentials.token)).await?;
                retried = true;
                continue;
            }
            bail!("Model discovery failed: HTTP {status}")
        };
        Ok(data
            .get("data")
            .unwrap_or(&data["models"])
            .as_array()
            .context("Invalid model list")?
            .iter()
            .filter(|x| x.get("visibility").is_none_or(|v| v == "list"))
            .filter_map(|x| {
                x["id"]
                    .as_str()
                    .or(x["slug"].as_str())
                    .or(x.as_str())
                    .map(String::from)
            })
            .collect())
    }
}
