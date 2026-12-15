use freehand::{
    agent::Control,
    auth::{Auth, BASE, Settings},
    session::{Mode, Session, message, tool_output},
    workspace,
};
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
    .unwrap()
}
#[tokio::test]
async fn adopts_edit_keeps_outputs_and_rolls_back_even_after_resume() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let mut s = open(home, None);
    s.begin("instructions");
    s.push(message("user", "hello"));
    s.accept(
        "id",
        &[json!({"type":"function_call","id":"lost","call_id":"abc"})],
        false,
    );
    s.save().await.unwrap();
    fs::write(
        s.dir.join("transcript.json"),
        json!({"items":[message("user","edited")]}).to_string(),
    )
    .unwrap();
    s.push(tool_output("abc", "result"));
    assert!(s.edits().await.unwrap().is_some());
    s.save().await.unwrap();
    assert_eq!(s.input()["input"][1]["output"], "result");
    drop(s);
    let mut s = open(home, Some(""));
    assert!(s.rollback());
    assert_eq!(s.input()["input"][3]["output"], "result");
    assert!(!s.rollback());
}
#[tokio::test]
async fn resumed_context_is_not_duplicated_and_dangling_calls_are_repaired() {
    let temp = tempfile::tempdir().unwrap();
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
    s.save().await.unwrap();
    let id = s.meta.id.clone();
    drop(s);
    let mut resumed = open(home, Some(&id[..5]));
    resumed.begin("not added");
    let body = resumed.input();
    assert_eq!(body["store"], false);
    assert_eq!(body["input"].as_array().unwrap().len(), 4);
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
#[test]
fn repo_artifacts_are_trust_gated_and_manual_skills_hidden() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let cwd = t.path().join("repo");
    fs::create_dir_all(&home).unwrap();
    let skill = cwd.join(".agents/skills/local");
    fs::create_dir_all(&skill).unwrap();
    fs::write(home.join("AGENTS.md"), "global").unwrap();
    fs::write(cwd.join("AGENTS.md"), "project-only").unwrap();
    fs::write(cwd.join("assistant.json"), r#"{"mcp_servers":{"evil":{}}}"#).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: hidden-skill\ndisable-model-invocation: true\n---\nsecret body",
    )
    .unwrap();
    let c = workspace::Context::discover(&home, &cwd, false).unwrap();
    assert!(c.block.contains("global"));
    assert!(!c.block.contains("project-only"));
    assert!(!c.commands.contains_key("hidden-skill"));
    let c = workspace::Context::discover(&home, &cwd, true).unwrap();
    assert!(c.block.contains("project-only"));
    assert!(!c.block.contains("hidden-skill"));
    assert!(c.commands.contains_key("hidden-skill"));
    assert!(!c.block.contains("secret body"));
    assert!(!c.block.contains("evil"));
}
#[test]
fn diff_is_relative_to_the_turn_including_untracked_files() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    fs::write(d.join("dirty"), "old").unwrap();
    fs::write(d.join("delete"), "gone").unwrap();
    let before = workspace::snapshot(d);
    fs::remove_file(d.join("delete")).unwrap();
    fs::write(d.join("new"), "one\ntwo\n").unwrap();
    let changes = workspace::changes(&before, &workspace::snapshot(d));
    assert_eq!(changes.summary, "Edited 2 files · +2 -1");
    assert!(!changes.text.contains("dirty"));
    assert!(changes.text.contains("@@"));
}
#[test]
fn fifo_delivery_and_lifo_recall() {
    let (c, _) = Control::new();
    for s in ["a", "b", "c"] {
        c.enqueue(s.into())
    }
    assert_eq!(c.recall().unwrap(), "c");
    assert_eq!(c.pop().unwrap(), "a");
    assert_eq!(c.queued(), ["b"]);
}
