use freehands::{
    auth::{Auth, BASE, Settings},
    session::Mode,
};
use serde_json::json;
use std::fs;

#[tokio::test]
async fn plan_is_never_used_for_storage_or_custom_urls() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let home = t.path().to_path_buf();
    fs::write(home.join("auth.json"), "{}").expect("failed to write auth.json");
    let s = Settings::new(home, BASE.into(), Auth::Auto, Some("fake".into()))
        .expect("failed to initialize settings");
    assert!(
        s.plan(Mode::Local)
            .expect("plan check for local mode should succeed")
    );
    assert_eq!(
        s.token(Mode::Api, None)
            .await
            .expect("token lookup for API mode should succeed"),
        "fake"
    );
    let mut custom = s;
    custom.base = "https://example.org".into();
    assert!(
        !custom
            .plan(Mode::Local)
            .expect("plan check for custom base URL should succeed")
    );
    custom.auth = Auth::Chatgpt;
    assert!(custom.plan(Mode::Local).is_err());
    assert!(custom.plan(Mode::Api).is_err());
}

#[tokio::test]
async fn model_list_understands_plan_visibility_and_api_ids() {
    use axum::{Json, Router, routing::get};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("failed to bind loopback test listener");
    let base = format!(
        "http://{}",
        l.local_addr()
            .expect("listener should have a local address")
    );
    let app=Router::new().route("/plan/models",get(||async{Json(json!({"models":[{"slug":"hidden","visibility":"hide"},{"slug":"allowed","visibility":"list"}]}))})).route("/api/models",get(||async{Json(json!({"data":[{"id":"api-model"},{"object":"model"}]}))}));
    let server = tokio::spawn(axum::serve(l, app).into_future());
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    for (route, want) in [("plan", "allowed"), ("api", "api-model")] {
        let s = Settings::new(
            t.path().into(),
            format!("{base}/{route}"),
            Auth::Api,
            Some("fake".into()),
        )
        .expect("failed to initialize settings");
        assert_eq!(
            s.models(Mode::Local)
                .await
                .expect("model list request should succeed"),
            [want]
        );
    }
    server.abort();
}

#[tokio::test]
async fn auto_uses_api_key_without_login_and_anonymous_calls_explain_login() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let s = Settings::new(
        t.path().into(),
        BASE.into(),
        Auth::Auto,
        Some("test".into()),
    )
    .expect("failed to initialize settings");
    assert_eq!(
        s.token(Mode::Local, None)
            .await
            .expect("token lookup with API key should succeed"),
        "test"
    );
    let s = Settings::new(t.path().into(), BASE.into(), Auth::Auto, None)
        .expect("failed to initialize anonymous settings");
    assert!(
        s.token(Mode::Local, None)
            .await
            .expect_err("anonymous local session should fail without login")
            .to_string()
            .contains("freehands login")
    );
}

#[test]
fn private_proxy_http_is_opt_in_and_api_only() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = "http://172.17.0.1:32123/v1";
    let new = |url: &str, auth| {
        Settings::with_private_http(dir.path().into(), url.into(), auth, None, true)
    };
    assert!(Settings::new(dir.path().into(), base.into(), Auth::Api, None).is_err());
    assert!(new(base, Auth::Api).is_ok());
    assert!(new(base, Auth::Auto).is_err());
    assert!(new(base, Auth::Chatgpt).is_err());
    for url in [
        "http://proxy.local",
        "http://172.32.0.1",
        "http://169.254.169.254",
        "http://192.168.0.1@example.org",
    ] {
        assert!(new(url, Auth::Api).is_err(), "{url}");
    }
    Ok(())
}

#[tokio::test]
async fn doctor_cli_routes_and_filters_without_disclosing_credentials() -> anyhow::Result<()> {
    use axum::{Json, Router, http::HeaderMap, routing::get};
    use std::process::Command;
    let home = tempfile::tempdir()?;
    // Even in Auto mode a custom endpoint is never eligible for plan credentials.
    fs::write(home.path().join("auth.json"), "{}")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let app = Router::new()
        .route("/v1/models", get(|headers: HeaderMap| async move {
            if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer doctor-test") {
                return Json(json!({}));
            }
            Json(json!({"models":[{"slug":"hidden","visibility":"hide"},{"slug":"visible","visibility":"list"},"literal",{"id":"id"},{"object":"model"}]}))
        }))
        .route("/bad/models", get(|| async { (axum::http::StatusCode::UNAUTHORIZED, "private error details") }));
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    for (path, auth) in [("v1", "auto"), ("bad", "api"), ("v1", "chatgpt")] {
        let base = format!("{origin}/{path}");
        let mut cmd = Command::new(crate::host::executable());
        cmd.current_dir(home.path())
            .env("FREEHANDS_HOME", home.path())
            .env("OPENAI_API_KEY", "doctor-test")
            .args([
                "--auth",
                auth,
                "--base-url",
                &format!("{base}///"),
                "doctor",
            ]);
        let out = tokio::task::spawn_blocking(move || cmd.output()).await??;
        let error = String::from_utf8(out.stderr)?;
        assert!(!error.contains("doctor-test") && !error.contains("private error details"));
        if auth == "auto" {
            assert!(out.status.success(), "{error}");
            assert_eq!(
                String::from_utf8(out.stdout)?.trim(),
                format!("3 models · API key · WebSocket · {base}")
            );
        } else {
            assert!(!out.status.success());
            assert!(
                error.contains(if auth == "api" {
                    "HTTP 401"
                } else {
                    "ChatGPT requires memory=self"
                }),
                "{error}"
            );
        }
    }
    server.abort();
    Ok(())
}

#[test]
fn logout_cli_removes_broken_registration_without_forgetting_installation() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let auth = home.path().join("auth.json");
    let id = home.path().join("host_id");
    let host = "urn:uuid:17940e2b-99d9-4cd3-bfa0-15ca66cf0541\n";
    fs::write(&id, host)?;
    // No issuer requests: the file cannot be decoded, then it is absent.
    fs::write(&auth, r#"{"access_token":"synthetic-token"}"#)?;
    for missing in [false, true] {
        let output = std::process::Command::new(crate::host::executable())
            .current_dir(home.path())
            .env("FREEHANDS_HOME", home.path())
            .args(["login", "--logout"])
            .output()?;
        assert!(!auth.try_exists()?);
        assert_eq!(fs::read_to_string(&id)?, host);
        assert_eq!(output.status.success(), missing);
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8(output.stderr)?.contains("synthetic-token"));
    }
    Ok(())
}

#[tokio::test]
async fn doctor_cli_limits_dotenv_to_home_and_previously_trusted_projects() -> anyhow::Result<()> {
    use axum::{Router, http::HeaderMap, routing::get};
    let home = tempfile::tempdir()?;
    let cwd = tempfile::tempdir()?;
    fs::create_dir(cwd.path().join(".git"))?;
    fs::write(home.path().join(".env"), "OPENAI_API_KEY=synthetic-home")?;
    fs::write(
        cwd.path().join(".env"),
        "OPENAI_API_KEY=synthetic-project\nOPENAI_BASE_URL=https://unused.invalid",
    )?;
    let local = cwd.path().join(".env.local");
    fs::write(&local, "export OPENAI_API_KEY='synthetic-local'")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            let n = match headers.get("authorization").and_then(|v| v.to_str().ok()) {
                Some("Bearer synthetic-home") => 1,
                Some("Bearer synthetic-local") => 2,
                Some("Bearer synthetic-env") => 3,
                _ => 0,
            };
            axum::Json(json!({"data":vec!["model"; n]}))
        }),
    );
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    for expected in [1, 2, 3, 0] {
        if expected == 2 {
            freehands::workspace::set_trust(home.path(), cwd.path(), true)?;
        }
        if expected == 0 {
            fs::write(&local, "OPENAI_API_KEY='synthetic-malformed")?;
        }
        let mut cmd = std::process::Command::new(crate::host::executable());
        cmd.current_dir(cwd.path())
            .env_remove("OPENAI_API_KEY")
            .env("FREEHANDS_HOME", home.path())
            .env("OPENAI_BASE_URL", &origin)
            .args(["--auth", "api", "doctor"]);
        if expected == 3 {
            cmd.env("OPENAI_API_KEY", "synthetic-env");
        }
        let out = tokio::task::spawn_blocking(move || cmd.output()).await??;
        let error = String::from_utf8(out.stderr)?;
        let text = String::from_utf8(out.stdout)?;
        assert!(!text.contains("synthetic-") && !error.contains("synthetic-"));
        if expected == 0 {
            assert!(
                !out.status.success() && error.contains("Invalid dotenv entry"),
                "{error}"
            );
        } else {
            assert!(out.status.success(), "{error}");
            assert_eq!(
                text.trim(),
                format!("{expected} models · API key · WebSocket · {origin}")
            );
        }
    }
    server.abort();
    Ok(())
}
