//! Transcript edits, recovery and writer ownership.
mod replay;
mod usage;

use crate::atomic;
use std::path::Path;

use super::*;
fn local(home: &Path) -> Session {
    Session::open(home, home, Mode::Local, "model".into(), "low".into(), None).unwrap()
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

#[tokio::test]
async fn successive_edits_keep_one_recovery_history_with_new_input() {
    let home = tempfile::tempdir().unwrap();
    let mut s = local(home.path());
    let path = s.dir.join("transcript.json");
    s.push(message("user", "original"));
    s.push(json!({"type":"function_call","call_id":"a"}));
    s.save().await.unwrap();
    s.push(tool_output("a", "result"));
    atomic(&path, &json!([{"type":"function_call","call_id":"a"}])).unwrap();
    s.edits().await.unwrap();
    s.save().await.unwrap();
    s.push(message("user", "follow-up"));
    atomic(&path, &[message("user", "replacement")]).unwrap();
    s.edits().await.unwrap();
    assert_eq!(
        s.items(),
        [message("user", "replacement"), message("user", "follow-up")]
    );
    s.save().await.unwrap();
    assert!(s.rollback());
    assert_eq!(
        s.items(),
        [
            message("user", "original"),
            json!({"type":"function_call","call_id":"a"}),
            tool_output("a", "result"),
            message("user", "follow-up"),
        ]
    );
    let good: Value =
        serde_json::from_slice(&fs::read(s.dir.join("last_good.json")).unwrap()).unwrap();
    assert_eq!(good["items"].as_array().unwrap(), s.items());
}

#[tokio::test]
async fn interrupted_batch_is_repaired_without_exposing_calls_to_the_editor() {
    let home = tempfile::tempdir().unwrap();
    let mut s = local(home.path());
    s.push(message("user", "run once"));
    s.save().await.unwrap();
    let path = s.dir.join("transcript.json");
    let prefix = fs::read(&path).unwrap();
    s.accept(
        "response",
        [json!({"type":"function_call","call_id":"active"})],
        false,
    );
    s.save_before_tools().await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), prefix);
    atomic(&path, &[message("user", "uncommitted edit")]).unwrap();
    drop(s);

    let mut resumed = Session::open(
        home.path(),
        home.path(),
        Mode::Local,
        String::new(),
        String::new(),
        Some(""),
    )
    .unwrap();
    assert!(resumed.edits().await.unwrap().is_none());
    let items = resumed.items();
    assert_eq!(items[0], message("user", "run once"));
    assert_eq!(items[1]["call_id"], "active");
    assert_eq!(
        items[2],
        tool_output("active", "[interrupted before completion]")
    );
    assert!(!resumed.rollback());
    resumed.save().await.unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        fs::read(resumed.dir.join("last_good.json")).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn last_writer_releases_session_even_if_an_unrelated_descriptor_survives() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let session = local(tmp.path());
    let path = session.dir.join("session.lock");
    // A process launched on a different thread can retain a duplicate open
    // file description until exec, despite close-on-exec being set.
    let _descriptor = session.lock.0.try_clone()?;
    let writer = Arc::clone(&session.lock);
    drop(session);
    assert!(crate::storage::try_lock(&path)?.is_none());
    drop(writer);
    assert!(crate::storage::try_lock(&path)?.is_some());
    Ok(())
}
