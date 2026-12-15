use crate::{atomic, lock, now, session::Mode};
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

impl Settings {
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
            http,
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
    async fn exchange(&self, form: &[(&str, &str)]) -> Result<Token> {
        let t: Token = self
            .http
            .post(format!("{ISSUER}/api/accounts/oauth/token"))
            .form(form)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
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
        for _ in 0..300 {
            if let Ok(f) = lock(&path) {
                return Ok(f);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("Timed out locking login")
    }
    pub async fn token(&self, mode: Mode, rejected: Option<&str>) -> Result<String> {
        if !self.plan(mode)? {
            return self.key.clone().context("Set OPENAI_API_KEY (required for memory=api) or run freehand login for memory=self");
        }
        let _guard = self.guard().await?;
        let path = self.home.join("auth.json");
        let mut l: Login =
            serde_json::from_slice(&tokio::fs::read(&path).await.context("Run freehand login")?)?;
        if l.expires_at <= now() + 300 || rejected == Some(&l.access_token) {
            let t = self
                .exchange(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", &l.client_id),
                    ("refresh_token", &l.refresh_token),
                    ("resource", BASE),
                ])
                .await?;
            l.access_token = t.access_token;
            l.refresh_token = t.refresh_token.unwrap_or(l.refresh_token);
            l.expires_at = now() + t.expires_in;
            tokio::task::spawn_blocking(move || {
                atomic(&path, &l)?;
                Ok(l.access_token)
            })
            .await?
        } else {
            Ok(l.access_token)
        }
    }
    pub async fn models(&self, mode: Mode) -> Result<Vec<String>> {
        let data: Value = self
            .http
            .get(format!("{}/models", self.base))
            .bearer_auth(self.token(mode, None).await?)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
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
        let discovery: Value = self
            .http
            .get(format!("{ISSUER}/.well-known/openid-configuration"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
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
        let mut tmp = tempfile::NamedTempFile::new_in(&self.home)?;
        writeln!(tmp, "{id}")?;
        tmp.persist(path)?;
        Ok(id)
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
        let _ = webbrowser::open(url.as_str());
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
        atomic(
            &path,
            &Login {
                client_id,
                access_token: t.access_token,
                refresh_token: t.refresh_token.context("Missing refresh token")?,
                expires_at: now() + t.expires_in,
            },
        )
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
