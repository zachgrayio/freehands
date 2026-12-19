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
