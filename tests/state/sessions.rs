use freehands::session::{Mode, Session, message, tool_output};
use serde_json::json;
use std::{fs, path::Path};

fn open(home: &Path, resume: Option<&str>) -> Session {
    Session::open(
        home,
        home,
        Mode::Local,
        "gpt-6".into(),
        "high".into(),
        resume,
    )
    .expect("failed to open test session")
}
#[tokio::test]
async fn adopts_edit_keeps_outputs_and_rolls_back_even_after_resume() {
    let temp = tempfile::tempdir().expect("failed to create temp test dir");
    let home = temp.path();
    let mut s = open(home, None);
    s.begin("instructions");
    s.push(message("user", "hello"));
    s.accept(
        "id",
        &[json!({"type":"function_call","id":"lost","call_id":"abc"})],
        false,
    );
    s.save().await.expect("failed to save session");
    fs::write(
        s.dir.join("transcript.json"),
        json!({"items":[message("user","edited"),json!({"type":"function_call","call_id":"abc"})]})
            .to_string(),
    )
    .expect("failed to write edited transcript.json");
    s.push(tool_output("abc", "result"));
    assert!(
        s.edits()
            .await
            .expect("failed to load transcript edits")
            .is_some()
    );
    s.save().await.expect("failed to save edited session");
    assert_eq!(s.input()["input"][1]["call_id"], "abc");
    assert_eq!(s.input()["input"][2]["output"], "result");
    drop(s);
    let mut s = open(home, Some(""));
    assert!(s.rollback());
    assert_eq!(s.input()["input"][3]["output"], "result");
    assert!(!s.rollback());
}
#[tokio::test]
async fn resumed_context_is_not_duplicated_and_dangling_calls_are_repaired() {
    let temp = tempfile::tempdir().expect("failed to create temp test dir");
    let home = temp.path();
    let mut s = open(home, None);
    s.begin("instructions");
    s.accept(
        "id",
        &[
            json!({"type":"reasoning","id":"dropped"}),
            json!({"type":"reasoning","id":"secret","encrypted_content":"keep"}),
            json!({"type":"function_call","id":"item","call_id":"abc"}),
        ],
        false,
    );
    s.save().await.expect("failed to save session");
    let id = s.meta.id.clone();
    drop(s);
    let mut resumed = open(home, Some(&id[..5]));
    resumed.begin("not added");
    let body = resumed.input();
    assert_eq!(body["store"], false);
    assert_eq!(
        body["input"]
            .as_array()
            .expect("request input should be an array")
            .len(),
        4
    );
    assert_eq!(body["input"][3]["call_id"], "abc");
    assert!(body["input"][1].get("id").is_none());
    assert_eq!(body["input"][1]["encrypted_content"], "keep");
    assert!(
        Session::open(
            home,
            home,
            Mode::Local,
            String::new(),
            String::new(),
            Some(&id)
        )
        .is_err()
    );
    assert_ne!(open(home, None).dir, resumed.dir);
}

#[tokio::test]
async fn malformed_metadata_does_not_hide_or_modify_healthy_sessions() {
    let temp = tempfile::tempdir().expect("failed to create temp test dir");
    let home = temp.path();
    let mut good = open(home, None);
    good.save().await.expect("failed to save healthy session");
    let broken = open(home, None);
    let file = broken.dir.join("session.json");
    fs::write(&file, "{").expect("failed to write malformed session.json");
    drop(broken);
    let sessions = freehands::session::list(home, home)
        .expect("listing sessions should ignore malformed metadata");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, good.meta.id);
    assert_eq!(
        fs::read_to_string(file).expect("failed to read malformed session.json"),
        "{"
    );
}
#[tokio::test]
async fn invalid_transcript_then_bare_list_edit_and_resume() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let mut s = open(t.path(), None);
    s.push(message("user", "old"));
    s.save().await.expect("failed to save session");
    let path = s.dir.join("transcript.json");
    for bad in ["{", "null", r#"{"items":[1]}"#] {
        fs::write(&path, bad).expect("failed to write invalid transcript");
        assert!(
            s.edits()
                .await
                .expect("checking invalid transcript should not fail")
                .expect("invalid transcript should report a notice")
                .contains("Invalid")
        );
        assert_eq!(s.input()["input"][0], message("user", "old"));
    }
    let edit = json!([message("user","new"),{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="}]}]);
    fs::write(&path, edit.to_string()).expect("failed to write bare list transcript");
    s.edits()
        .await
        .expect("applying bare list transcript edit should succeed");
    assert_eq!(s.input()["input"], edit);
    drop(s);
    let resumed = open(t.path(), Some(""));
    assert_eq!(resumed.input()["input"], edit);
}
#[test]
fn unknown_price_is_not_reported_as_real_spend() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let usage = json!({"input_tokens":1000000,"output_tokens":1000000,"input_tokens_details":{"cached_tokens":1000000}});
    let mut s = open(t.path(), None);
    s.meta.model = "gpt-6-unlisted".into();
    s.meta.account(&usage);
    assert_eq!(s.meta.cost, 0.);
    assert!(!s.meta.summary(100).contains('$'));
    let mut s = open(t.path(), None);
    s.meta.model = "gpt-6-astra".into();
    s.meta.account(&usage);
    assert!((s.meta.cost - 77.).abs() < 1e-10);
    assert!(s.meta.summary(100).contains("$77.000"));
}
