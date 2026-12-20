//! Refresh policy and cross-process credential rotation.
use super::{BASE, Login, Settings};
use crate::{atomic, now, session::Mode};
use anyhow::{Context, Result, ensure};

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
            if text.is_empty() || text == "null" {
                return Some("400_bad_request_empty");
            }
            let auth = [
                "authentication failed",
                "authentication required",
                "unauthorized",
                "invalid_token",
                "token_expired",
                "token expired",
                "expired token",
                "invalid token",
                "invalid access token",
                "invalid_access_token",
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

impl Settings {
    /// Resolve a bearer token for `mode`, rotating ChatGPT credentials if needed.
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
            let token=self.key.clone().context("Set OPENAI_API_KEY (required for memory=api) or run freehands login for memory=self")?;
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
        let mut login: Login = serde_json::from_slice(
            &tokio::fs::read(&path)
                .await
                .context("Run freehands login")?,
        )?;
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
}
