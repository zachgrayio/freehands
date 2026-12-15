use crate::{atomic, now, session::Mode, try_lock};
use anyhow::{Context, Result, bail, ensure};
use axum::{Router, extract::Query, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::sync::mpsc;
use uuid::Uuid;

pub const BASE: &str = "https://api.openai.com/v1";
const ISSUER: &str = "https://auth.openai.com";
const PLAN: &str = "chatgpt.tokens.use.direct";
#[derive(Clone, Copy, clap::ValueEnum, PartialEq)]
pub enum Auth {
    Auto,
    Api,
    Chatgpt,
}
#[derive(Clone)]
pub struct Settings {
    pub home: PathBuf,
    pub base: String,
    pub auth: Auth,
    pub key: Option<String>,
    pub http: Client,
    rotations: tokio_util::task::TaskTracker,
    pub context_window: u64,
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

const REFRESH_MARGIN_S: u64 = 300;

// Resolve route and bearer together: an external login/logout can change auto mode.
pub(crate) struct Credentials {
    pub token: String,
    pub plan: bool,
    pub rotated: bool,
}

/// The plan gateway sometimes returns an empty 400 instead of a 401. A normal
/// validation error mentioning token *limits* must not rotate credentials.
pub(crate) fn refresh_reason(status: u16, body: &str) -> Option<&'static str> {
    match status {
        401 => Some("401_unauthorized"),
        400 => {
            let text = body.trim().to_ascii_lowercase();
            let auth = text.is_empty()
                || text == "null"
                || [
                    "authentication",
                    "unauthorized",
                    "invalid_token",
                    "token_expired",
                    "token expired",
                    "expired token",
                    "invalid token",
                    "access token",
                    "access_token",
                    "token has expired",
                    "token is expired",
                    "token revoked",
                ]
                .iter()
                .any(|part| text.contains(part));
            auth.then_some("400_bad_request")
        }
        _ => None,
    }
}

const FINITE: Duration = Duration::from_secs(30);

pub(crate) async fn read_body(mut r: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        ensure!(
            chunk.len() <= limit - bytes.len(),
            "Response exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

impl Settings {
    /// Call after stopping all producers of new credential requests.
    pub async fn finish_rotations(&self) {
        self.rotations.close();
        self.rotations.wait().await;
    }
    pub fn new(home: PathBuf, base: String, auth: Auth, key: Option<String>) -> Result<Self> {
        let mut directory = std::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(&home)?;
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(120))
            .user_agent("freehand/0.1")
            .build()?;
        let base = base.trim_end_matches('/').to_owned();
        let url = Url::parse(&base)?;
        ensure!(
            url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
            "Use HTTPS outside loopback"
        );
        Ok(Self {
            home,
            base,
            auth,
            key: key.filter(|s| !s.is_empty()),
            context_window: 272_000,
            http,
            rotations: Default::default(),
            #[cfg(test)]
            test_origin: None,
        })
    }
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
    pub async fn plan_async(&self, mode: Mode) -> Result<bool> {
        if self.auth == Auth::Auto && mode == Mode::Local && self.base == BASE {
            return Ok(tokio::fs::metadata(self.home.join("auth.json"))
                .await
                .is_ok_and(|m| m.is_file()));
        }
        self.plan(mode)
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
    pub async fn token(&self, mode: Mode, rejected: Option<&str>) -> Result<String> {
        Ok(self.credentials(mode, rejected).await?.token)
    }
    pub(crate) async fn credentials(
        &self,
        mode: Mode,
        rejected: Option<&str>,
    ) -> Result<Credentials> {
        if !self.plan_async(mode).await? {
            ensure!(
                rejected.is_none(),
                "ChatGPT login changed during the request. Retry the turn."
            );
            let token=self.key.clone().context("Set OPENAI_API_KEY (required for memory=api) or run freehand login for memory=self")?;
            return Ok(Credentials {
                token,
                plan: false,
                rotated: false,
            });
        }
        // Read *after* acquiring the OS lock. If another process replaced the
        // rejected bearer, use its replacement instead of rotating a second time.
        let guard = self.guard().await?;
        let path = self.home.join("auth.json");
        let mut login: Login =
            serde_json::from_slice(&tokio::fs::read(&path).await.context("Run freehand login")?)?;
        if login.expires_at > now() + REFRESH_MARGIN_S && rejected != Some(&login.access_token) {
            return Ok(Credentials {
                token: login.access_token,
                plan: true,
                rotated: false,
            });
        }
        // A cancelled model picker must not discard a newly rotated refresh token.
        // Once the exchange starts, keep the lock until the replacement is durable.
        let settings = self.clone();
        self.rotations
            .spawn(async move {
                let t = settings
                    .exchange(&[
                        ("grant_type", "refresh_token"),
                        ("client_id", &login.client_id),
                        ("refresh_token", &login.refresh_token),
                        ("resource", BASE),
                    ])
                    .await?;
                ensure!(!t.access_token.is_empty(), "Missing refreshed access token");
                login.access_token = t.access_token;
                if let Some(refresh) = t.refresh_token.filter(|value| !value.is_empty()) {
                    login.refresh_token = refresh;
                }
                login.expires_at = now() + t.expires_in;
                tokio::task::spawn_blocking(move || {
                    let _guard = guard;
                    atomic(&path, &login)?;
                    Ok(Credentials {
                        token: login.access_token,
                        plan: true,
                        rotated: true,
                    })
                })
                .await?
            })
            .await?
    }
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
                break crate::cpu(move || serde_json::from_slice(&data)).await??;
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
    async fn revoke(&self, login: Login) -> Result<()> {
        let response = self
            .http
            .get(format!("{ISSUER}/.well-known/openid-configuration"))
            .send()
            .await?
            .error_for_status()?;
        let discovery: Value = serde_json::from_slice(&read_body(response, 1 << 20).await?)?;
        let url = discovery["revocation_endpoint"]
            .as_str()
            .context("No revocation endpoint")?;
        ensure!(
            url.starts_with(&format!("{ISSUER}/")),
            "Unexpected revocation endpoint"
        );
        self.http
            .post(url)
            .form(&[
                ("token", login.refresh_token.as_str()),
                ("client_id", login.client_id.as_str()),
                ("token_type_hint", "refresh_token"),
            ])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
    // Unlike the per-request state and nonce, this identifies the installation.
    // It must survive a failed registration, a process restart, and logout.
    async fn host_id(&self) -> Result<String> {
        use std::io::{ErrorKind, Write};
        let _guard = self.guard().await?;
        let path = self.home.join("host_id");
        match tokio::fs::read_to_string(&path).await {
            Ok(raw) => {
                if let Ok(id) = Uuid::parse_str(raw.trim()) {
                    return Ok(id.urn().to_string());
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let id = Uuid::new_v4().urn().to_string();
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = _guard;
            let mut tmp = tempfile::NamedTempFile::new_in(home)?;
            writeln!(tmp, "{id}")?;
            tmp.persist(path)?;
            Ok(id)
        })
        .await?
    }

    async fn authorize_url(
        &self,
        redirect: &str,
        state: &str,
        nonce: &str,
        verifier: &str,
    ) -> Result<Url> {
        let host_id = self.host_id().await?;
        let mut url = Url::parse(&format!("{ISSUER}/api/accounts/authorize"))?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", "dynamic_agent_client"),
            ("response_type", "code"),
            ("redirect_uri", redirect),
            (
                "scope",
                "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
            ),
            ("resource", BASE),
            ("state", state),
            ("nonce", nonce),
            ("code_challenge", &B64.encode(Sha256::digest(verifier))),
            ("code_challenge_method", "S256"),
            ("agent_name_hint", "freehand"),
            ("ext_agent_host_id", host_id.as_str()),
        ]);
        Ok(url)
    }

    pub async fn login(&self, logout: bool) -> Result<()> {
        let path = self.home.join("auth.json");
        if logout {
            let _guard = self.guard().await?;
            if !tokio::fs::try_exists(&path).await? {
                return Ok(());
            }
            let data = tokio::fs::read(&path).await?;
            tokio::fs::remove_file(path).await?;
            let login = serde_json::from_slice(&data)?;
            match tokio::time::timeout(Duration::from_secs(15), self.revoke(login)).await {
                Ok(Ok(())) => println!("Revoked login"),
                _ => eprintln!("Removed local login; could not confirm remote revocation"),
            }
            return Ok(());
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:1455").await?;
        let redirect = "http://127.0.0.1:1455/auth/callback";
        let state = Uuid::new_v4().to_string();
        let nonce = Uuid::new_v4().to_string();
        let verifier = format!("{}{}", Uuid::new_v4(), Uuid::new_v4());
        let url = self
            .authorize_url(redirect, &state, &nonce, &verifier)
            .await?;
        let (tx, mut rx) = mpsc::channel(1);
        let app = Router::new().route(
            "/auth/callback",
            get(move |Query(q): Query<HashMap<String, String>>| async move {
                if q.get("state") != Some(&state) {
                    return "Invalid state";
                }
                let _ = tx.try_send(q);
                "Return to freehand to check login."
            }),
        );
        println!("Open {url}");
        tokio::task::spawn_blocking(move || {
            let _ = webbrowser::open(url.as_str());
        })
        .await?;
        let q=tokio::time::timeout(Duration::from_secs(180),async {
            tokio::select! {
                r = axum::serve(listener,app).into_future() => {r?; bail!("Login listener stopped")},
                q = rx.recv() => q.context("Login stopped"),
            }
        }).await??;
        let client_id = q
            .get("client_id")
            .context("Missing issued client ID")?
            .clone();
        ensure!(
            !client_id.is_empty() && client_id != "dynamic_agent_client",
            "Invalid registration"
        );
        let t = self
            .exchange(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client_id),
                ("code", q.get("code").context("Login denied")?),
                ("code_verifier", &verifier),
                ("redirect_uri", redirect),
                ("resource", BASE),
            ])
            .await?;
        let claims: Value = serde_json::from_slice(
            &B64.decode(
                t.id_token
                    .context("Missing ID token")?
                    .split('.')
                    .nth(1)
                    .context("Invalid ID token")?,
            )?,
        )?;
        ensure!(
            claims["iss"] == ISSUER
                && claims["nonce"] == nonce
                && claims["exp"].as_u64().unwrap_or(0) > now()
                && claims["sub"].is_string()
                && (claims["aud"] == client_id
                    || claims["aud"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|x| x == &client_id))),
            "Unexpected login claims"
        );
        let _guard = self.guard().await?;
        tokio::task::spawn_blocking(move || {
            let _guard = _guard;
            atomic(
                &path,
                &Login {
                    client_id,
                    access_token: t.access_token,
                    refresh_token: t.refresh_token.context("Missing refresh token")?,
                    expires_at: now() + t.expires_in,
                },
            )
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn authorize_uses_a_stable_installation_urn_before_registration() -> Result<()> {
        let home = tempfile::tempdir()?;
        let settings = || Settings::new(home.path().into(), BASE.into(), Auth::Auto, None);
        for state in ["attempt1", "attempt2"] {
            let url = settings()?
                .authorize_url(
                    "http://127.0.0.1:1455/auth/callback",
                    state,
                    "nonce",
                    "verifier",
                )
                .await?;
            let params: HashMap<_, _> = url.query_pairs().collect();
            let host = &params["ext_agent_host_id"];
            assert!(host.starts_with("urn:uuid:"));
            assert_eq!(Uuid::parse_str(host)?.get_version_num(), 4);
            assert_eq!(params["state"], state);
            assert_eq!(
                host,
                std::fs::read_to_string(home.path().join("host_id"))?.trim()
            );
            if state == "attempt1" {
                assert_eq!(host, &settings()?.host_id().await?);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod rotation_tests;
