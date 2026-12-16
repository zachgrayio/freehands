use freehand::{
    auth::{Auth, BASE, Settings},
    session::Mode,
};
use serde_json::json;
use std::fs;

#[tokio::test]
async fn plan_is_never_used_for_storage_or_custom_urls() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().to_path_buf();
    fs::write(home.join("auth.json"), "{}").unwrap();
    let s = Settings::new(home, BASE.into(), Auth::Auto, Some("fake".into())).unwrap();
    assert!(s.plan(Mode::Local).unwrap());
    assert_eq!(s.token(Mode::Api, None).await.unwrap(), "fake");
    let mut custom = s;
    custom.base = "https://example.org".into();
    assert!(!custom.plan(Mode::Local).unwrap());
    custom.auth = Auth::Chatgpt;
    assert!(custom.plan(Mode::Local).is_err());
    assert!(custom.plan(Mode::Api).is_err());
}

#[tokio::test]
async fn model_list_understands_plan_visibility_and_api_ids() {
    use axum::{Json, Router, routing::get};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app=Router::new().route("/plan/models",get(||async{Json(json!({"models":[{"slug":"hidden","visibility":"hide"},{"slug":"allowed","visibility":"list"}]}))})).route("/api/models",get(||async{Json(json!({"data":[{"id":"api-model"},{"object":"model"}]}))}));
    let server = tokio::spawn(axum::serve(l, app).into_future());
    let t = tempfile::tempdir().unwrap();
    for (route, want) in [("plan", "allowed"), ("api", "api-model")] {
        let s = Settings::new(
            t.path().into(),
            format!("{base}/{route}"),
            Auth::Api,
            Some("fake".into()),
        )
        .unwrap();
        assert_eq!(s.models(Mode::Local).await.unwrap(), [want]);
    }
    server.abort();
}

#[tokio::test]
async fn auto_uses_api_key_without_login_and_anonymous_calls_explain_login() {
    let t = tempfile::tempdir().unwrap();
    let s = Settings::new(
        t.path().into(),
        BASE.into(),
        Auth::Auto,
        Some("test".into()),
    )
    .unwrap();
    assert_eq!(s.token(Mode::Local, None).await.unwrap(), "test");
    let s = Settings::new(t.path().into(), BASE.into(), Auth::Auto, None).unwrap();
    assert!(
        s.token(Mode::Local, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("freehand login")
    );
}
