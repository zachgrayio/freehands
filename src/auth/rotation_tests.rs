//! Fake OAuth and HTTP/2 Responses endpoints. All credentials and state are local fixtures.
use super::*;
use crate::{
    agent::{Agent, Control},
    session::Session,
};
use axum::{
    Form, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct History {
    replies: VecDeque<(u16, &'static str)>,
    bearers: Vec<String>,
    refreshes: Vec<String>,
    inputs: Vec<Value>,
}
type Log = Arc<Mutex<History>>;
async fn exchange(
    State(log): State<Log>,
    Form(form): Form<HashMap<String, String>>,
) -> Json<Value> {
    assert_eq!(form["grant_type"], "refresh_token");
    assert!(!form.contains_key("scope"));
    let mut history = log.lock().unwrap();
    history.refreshes.push(form["refresh_token"].clone());
    let n = history.refreshes.len();
    Json(
        json!({"access_token":format!("access-{n}"),"refresh_token":format!("refresh-{n}"),"expires_in":3600}),
    )
}
async fn respond(
    State(log): State<Log>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, String) {
    let mut h = log.lock().unwrap();
    h.bearers
        .push(headers["authorization"].to_str().unwrap().into());
    h.inputs.push(body["input"].clone());
    if let Some((code, text)) = h.replies.pop_front() {
        return (StatusCode::from_u16(code).unwrap(), text.into());
    }
    let done = json!({"type":"response.completed","response":{"id":"ok","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}});
    (StatusCode::OK, format!("data: {done}\n\n"))
}
struct Fixture {
    _home: tempfile::TempDir,
    log: Log,
    agent: Agent,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort()
    }
}
impl Fixture {
    async fn new(replies: Vec<(u16, &'static str)>) -> Result<Self> {
        let log = Arc::new(Mutex::new(History {
            replies: replies.into(),
            ..Default::default()
        }));
        let routes = Router::new()
            .route(
                "/models",
                get(|headers: HeaderMap| async move {
                    if headers["authorization"] == "Bearer access-0" {
                        return (StatusCode::BAD_REQUEST, String::new());
                    }
                    (
                        StatusCode::OK,
                        json!({"models":[{"slug":"test"}]}).to_string(),
                    )
                }),
            )
            .route("/responses", post(respond))
            .route("/api/accounts/oauth/token", post(exchange))
            .with_state(log.clone());
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let home = tempfile::tempdir()?;
        let mut settings = Settings::new(home.path().into(), BASE.into(), Auth::Auto, None)?;
        settings.test_origin = Some(format!("http://{}", socket.local_addr()?));
        settings.http = Client::builder()
            .no_proxy()
            .http2_prior_knowledge()
            .build()?;
        let server = tokio::spawn(axum::serve(socket, routes).into_future());
        let session = Session::open(
            home.path(),
            home.path(),
            Mode::Local,
            "mock".into(),
            "medium".into(),
            None,
        )?;
        let agent = Agent::new(settings, session, "context".into());
        let f = Self {
            _home: home,
            log,
            agent,
            server,
        };
        f.seed(3600)?;
        Ok(f)
    }
    fn seed(&self, seconds: u64) -> Result<()> {
        atomic(
            &self.agent.settings.home.join("auth.json"),
            &Login {
                client_id: "mock".into(),
                access_token: "access-0".into(),
                refresh_token: "refresh-0".into(),
                expires_at: now() + seconds,
            },
        )
    }
    fn events(&self) -> Result<String> {
        Ok(std::fs::read_to_string(
            self.agent.session.dir.join("events.jsonl"),
        )?)
    }
}

#[tokio::test]
async fn proactive_rotation_within_five_minutes_and_peer_refresh() -> Result<()> {
    let mut f = Fixture::new(vec![]).await?;
    let (c, _) = Control::new();
    f.agent.turn("one", &c).await?;
    f.seed(299)?;
    f.agent.turn("two", &c).await?;
    // A second process refreshes the credential that this process used last.
    f.agent
        .settings
        .token(Mode::Local, Some("access-1"))
        .await?;
    f.agent.turn("three", &c).await?;
    let h = f.log.lock().unwrap();
    assert_eq!(
        h.bearers,
        ["Bearer access-0", "Bearer access-1", "Bearer access-2"]
    );
    assert_eq!(h.refreshes, ["refresh-0", "refresh-1"]);
    assert_eq!(f.events()?.matches("proactive_refresh").count(), 2);
    Ok(())
}

#[tokio::test]
async fn rejected_bearer_can_only_rotate_once_concurrently() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    let a = &f.agent.settings;
    let b = a.clone();
    let (x, y) = tokio::join!(
        a.token(Mode::Local, Some("access-0")),
        b.token(Mode::Local, Some("access-0"))
    );
    assert_eq!(x?, "access-1");
    assert_eq!(y?, "access-1");
    assert_eq!(f.log.lock().unwrap().refreshes, ["refresh-0"]);
    Ok(())
}

#[tokio::test]
async fn reactive_refresh_replays_same_input_once_without_counting_failed_call() -> Result<()> {
    for (code, body) in [
        (400, ""),
        (400, r#"{"error":{"message":"Access token expired"}}"#),
        (401, "unauthorized"),
    ] {
        let mut f = Fixture::new(vec![(code, body)]).await?;
        f.agent.turn("test", &Control::new().0).await?;
        let h = f.log.lock().unwrap();
        assert_eq!(h.bearers, ["Bearer access-0", "Bearer access-1"]);
        assert_eq!(h.inputs[0], h.inputs[1]);
        assert_eq!(f.agent.session.meta.calls, 1);
        let events = f.events()?;
        assert!(events.contains(if code == 400 {
            "400_bad_request"
        } else {
            "401_unauthorized"
        }));
        assert!(!events.contains("access-0") && !events.contains("refresh-0"));
    }
    Ok(())
}

#[tokio::test]
async fn mixed_400_and_401_share_a_single_retry_budget() -> Result<()> {
    let mut f = Fixture::new(vec![(400, ""), (401, "expired")]).await?;
    assert!(f.agent.turn("test", &Control::new().0).await.is_err());
    let h = f.log.lock().unwrap();
    assert_eq!(h.refreshes, ["refresh-0"]);
    assert_eq!(h.bearers.len(), 2);
    Ok(())
}

#[tokio::test]
async fn validation_and_token_limit_errors_do_not_rotate() -> Result<()> {
    for message in [
        "unsupported model",
        "too many tokens",
        "invalid max_output_tokens",
    ] {
        let mut f = Fixture::new(vec![(400, message)]).await?;
        let err = f.agent.turn("test", &Control::new().0).await.unwrap_err();
        assert!(err.to_string().contains(message));
        assert!(f.log.lock().unwrap().refreshes.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn edited_transcript_is_restored_before_auth_retry() -> Result<()> {
    let mut f = Fixture::new(vec![(400, ""), (400, "")]).await?;
    let s = &mut f.agent.session;
    s.push(crate::session::message("user", "original"));
    s.save().await?;
    atomic(
        &s.dir.join("transcript.json"),
        &json!({"items":[crate::session::message("user","edited")]}),
    )?;
    f.agent.turn("continue", &Control::new().0).await?;
    let h = f.log.lock().unwrap();
    assert_eq!(
        h.bearers,
        ["Bearer access-0", "Bearer access-0", "Bearer access-1"]
    );
    assert_eq!(h.inputs[0][0]["content"][0]["text"], "edited");
    assert_eq!(h.inputs[1][0]["content"][0]["text"], "original");
    assert_eq!(h.inputs[1], h.inputs[2]);
    Ok(())
}

#[tokio::test]
async fn model_picker_uses_the_same_rotation_policy() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    assert_eq!(f.agent.settings.models(Mode::Local).await?, ["test"]);
    assert_eq!(f.log.lock().unwrap().refreshes, ["refresh-0"]);
    Ok(())
}

#[tokio::test]
async fn compaction_on_gateway_overflow_does_not_rotate_or_drain_queue() -> Result<()> {
    let mut fixture = Fixture::new(vec![(
        400,
        r#"{"error":{"code":"context_length_exceeded","message":"input too large"}}"#,
    )])
    .await?;
    let s = &mut fixture.agent.session;
    s.meta.compaction.keep_recent_tokens = 1;
    s.begin("workspace");
    s.push(crate::session::message(
        "user",
        &"previous request".repeat(300),
    ));
    let (c, _) = Control::new();
    c.enqueue("later".to_owned());
    fixture.agent.turn("latest", &c).await?;
    let history = fixture.log.lock().unwrap();
    assert!(history.refreshes.is_empty());
    assert_eq!(history.inputs.len(), 3);
    assert!(history.inputs[1].to_string().contains("previous request"));
    assert!(!history.inputs[1].to_string().contains("latest"));
    assert!(history.inputs[2].to_string().contains("latest"));
    assert_eq!(c.queued(), ["later"]);
    Ok(())
}

#[tokio::test]
async fn cancelled_turn_does_not_wait_for_another_login() -> Result<()> {
    let mut f = Fixture::new(vec![]).await?;
    let _lock = crate::lock(&f.agent.settings.home.join("auth.lock"))?;
    let (control, _) = Control::new();
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        control.cancel.cancel();
    };
    let (result, _) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(f.agent.turn("test", &control), cancel)
    })
    .await?;
    assert!(result.unwrap_err().to_string().contains("Interrupted"));
    assert!(f.log.lock().unwrap().bearers.is_empty());
    Ok(())
}

#[tokio::test]
async fn shutdown_persists_a_rotation_after_its_caller_leaves() -> Result<()> {
    let mut f = Fixture::new(vec![]).await?;
    f.seed(0)?;
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let settings = &mut f.agent.settings;
    settings.test_origin = Some(format!("http://{}", socket.local_addr()?));
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (ready, gate) = (started.clone(), release.clone());
    let app = Router::new().route(
        "/api/accounts/oauth/token",
        post(move || async move {
            ready.notify_one();
            gate.notified().await;
            Json(json!({"access_token":"next","refresh_token":"replacement","expires_in":3600}))
        }),
    );
    let server = tokio::spawn(axum::serve(socket, app).into_future());
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            _ = started.notified() => (),
            _ = settings.token(Mode::Local, None) => panic!("exchange finished before release"),
        }
        release.notify_one();
        settings.finish_rotations().await;
    })
    .await?;
    server.abort();
    let login: Login = serde_json::from_slice(&std::fs::read(settings.home.join("auth.json"))?)?;
    assert_eq!(login.refresh_token, "replacement");
    Ok(())
}
