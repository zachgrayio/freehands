use crate::atomic;
use std::path::Path;

use super::*;
fn local(home: &Path) -> Session {
    Session::open(home, home, Mode::Local, "model".into(), "low".into(), None).unwrap()
}
#[tokio::test]
async fn usage_tracks_appends_but_not_edits_or_model_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = local(dir.path());
    s.push(message("user", "input"));
    s.meta
        .account(&json!({"input_tokens":90000,"output_tokens":10000}));
    s.accept("id", &[message("assistant", "done")], true);
    assert_eq!(s.meta.context, 90000);
    let before = 90000 + compaction::tokens(&[message("assistant", "done")]);
    assert_eq!(s.context_size().await.unwrap(), before);
    s.push(message("user", "next"));
    assert!(s.context_size().await.unwrap() > before);
    s.save().await.unwrap();
    s.meta.model = "other".into();
    assert!(s.context_size().await.unwrap() < 1000);
    s.meta.model = "model".into();
    atomic(
        &s.dir.join("transcript.json"),
        &json!([message("user", "edited")]),
    )
    .unwrap();
    s.edits().await.unwrap();
    assert!(s.context_size().await.unwrap() < 1000);
}
#[tokio::test]
async fn missing_usage_does_not_move_the_measured_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = local(dir.path());
    s.push(message("user", "hello"));
    s.meta.account(&json!({"input_tokens":70000}));
    s.accept("one", &[message("assistant", "ok")], true);
    s.push(message("user", "next"));
    s.meta.account(&Value::Null);
    s.accept("two", &[message("assistant", "reply")], true);
    assert_eq!(s.meta.context, 70000);
    assert_eq!(
        s.context_size().await.unwrap(),
        compaction::tokens(&s.transcript.items)
    );
}
#[tokio::test]
async fn config_pinned_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    atomic(
        &path,
        &json!({"compaction":{"enabled":true,"reserve_tokens":123}}),
    )
    .unwrap();
    let mut s = local(dir.path());
    s.save().await.unwrap();
    drop(s);
    fs::remove_file(path).unwrap();
    let resumed = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )
    .unwrap();
    assert!(resumed.meta.compaction.enabled);
    assert_eq!(resumed.meta.compaction.reserve_tokens, 123);
}

#[tokio::test]
async fn self_edit_cannot_remove_the_call_that_writes_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = local(dir.path());
    s.push(message("user", "clean context"));
    s.push(json!({"type":"function_call","call_id":"active"}));
    s.save().await.unwrap();
    atomic(
        &s.dir.join("transcript.json"),
        &json!([message("user", "summary")]),
    )
    .unwrap();
    s.push(tool_output("active", "done"));
    let before = s.input();
    assert!(s.edits().await.unwrap().unwrap().contains("Invalid"));
    assert_eq!(s.input(), before);
    assert!(!s.rollback());
}

#[tokio::test]
async fn resume_repairs_orphans_even_when_last_good_is_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = local(dir.path());
    s.push(tool_output("gone", "orphan"));
    s.push(json!({"type":"function_call","call_id":"valid"}));
    s.push(tool_output("valid", "keep"));
    s.push(tool_output("valid", "duplicate"));
    s.push(message("user", "continue"));
    s.save().await.unwrap();
    drop(s);
    let mut s = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        Some(""),
    )
    .unwrap();
    s.edits().await.unwrap();
    let input = s.input();
    assert_eq!(input["input"].as_array().unwrap().len(), 3);
    assert_eq!(input["input"][1], tool_output("valid", "keep"));
    assert_eq!(input["input"][2], message("user", "continue"));
}
