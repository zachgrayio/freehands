//! Browser login, installation identity and revocation.
use super::{BASE, ISSUER, Login, Settings, read_body};
use crate::{atomic, now};
use anyhow::{Context, Result, bail, ensure};

use axum::{Router, extract::Query, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};

use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, time::Duration};
use tokio::sync::mpsc;
use uuid::Uuid;

impl Settings {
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
            ("agent_name_hint", "freehands"),
            ("ext_agent_host_id", host_id.as_str()),
        ]);
        Ok(url)
    }

    /// Sign in with ChatGPT via browser PKCE, or revoke and remove a saved login.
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
                "Return to freehands to check login."
            }),
        );
        println!("Open {url}");
        tokio::task::spawn_blocking(move || {
            let _ = webbrowser::open(url.as_str());
        })
        .await?;
        let (finish, done) = tokio::sync::oneshot::channel();
        let mut listener = std::pin::pin!(
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = done.await;
                })
                .into_future()
        );
        let mut q = tokio::time::timeout(Duration::from_secs(180), async {
            tokio::select! {
                r = &mut listener => {r?; bail!("Login listener stopped")},
                q = rx.recv() => q.context("Login stopped"),
            }
        })
        .await??;
        let _ = finish.send(());
        let _ = tokio::time::timeout(Duration::from_secs(2), listener).await;
        let client_id = q.remove("client_id").context("Missing issued client ID")?;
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
    use crate::auth::Auth;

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
