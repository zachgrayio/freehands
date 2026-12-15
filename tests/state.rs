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

#[tokio::test]
async fn malformed_metadata_does_not_hide_or_modify_healthy_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let mut good = open(home, None);
    good.save().await.unwrap();
    let broken = open(home, None);
    let file = broken.dir.join("session.json");
    fs::write(&file, "{").unwrap();
    drop(broken);
    let sessions = freehand::session::list(home, home).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, good.meta.id);
    assert_eq!(fs::read_to_string(file).unwrap(), "{");
}
#[tokio::test]
async fn invalid_transcript_then_bare_list_edit_and_resume() {
    let t = tempfile::tempdir().unwrap();
    let mut s = open(t.path(), None);
    s.push(message("user", "old"));
    s.save().await.unwrap();
    let path = s.dir.join("transcript.json");
    for bad in ["{", "null", r#"{"items":[1]}"#] {
        fs::write(&path, bad).unwrap();
        assert!(s.edits().await.unwrap().unwrap().contains("Invalid"));
        assert_eq!(s.input()["input"][0], message("user", "old"));
    }
    let edit = json!([message("user","new"),{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,abc"}]}]);
    fs::write(&path, edit.to_string()).unwrap();
    s.edits().await.unwrap();
    assert_eq!(s.input()["input"], edit);
    drop(s);
    let resumed = open(t.path(), Some(""));
    assert_eq!(resumed.input()["input"], edit);
}
#[test]
fn unknown_price_is_not_reported_as_real_spend() {
    let t = tempfile::tempdir().unwrap();
    let usage = json!({"input_tokens":1000000,"output_tokens":1000000,"input_tokens_details":{"cached_tokens":1000000}});
    let mut s = open(t.path(), None);
    s.meta.model = "unknown".into();
    s.meta.account(&usage);
    assert_eq!(s.meta.cost, 0.);
    assert!(!s.meta.summary(100).contains('$'));
    let mut s = open(t.path(), None);
    s.meta.account(&usage);
    assert_eq!(s.meta.cost, 15.25);
    assert!(s.meta.summary(100).contains("$15.250"));
}
#[test]
fn trust_is_scoped_to_repository_and_unknown_values_prompt_again() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let root = home.join("repo");
    let cwd = root.join("sub");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    assert_eq!(workspace::trust(home, &cwd).unwrap(), None);
    workspace::set_trust(home, &cwd, true).unwrap();
    assert_eq!(workspace::trust(home, &root).unwrap(), Some(true));
    workspace::set_trust(home, &root, false).unwrap();
    assert_eq!(workspace::trust(home, &cwd).unwrap(), Some(false));
    freehand::configure(home, |v| {
        v["projects"][root.to_str().unwrap()] = json!("oops")
    })
    .unwrap();
    assert_eq!(workspace::trust(home, &cwd).unwrap(), None);
}
#[test]
fn manual_skill_flags_and_user_commands_obey_frontmatter() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    for (name, value) in [
        ("private-a", "yes"),
        ("private-b", "TRUE"),
        ("normal-skill", "false"),
    ] {
        let path = home.join("skills").join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("SKILL.md"),format!("---\ndisable-model-invocation: {value}\ndescription: about-{name}\n---\nDo not auto-load body")).unwrap()
    }
    fs::create_dir(home.join("commands")).unwrap();
    fs::write(
        home.join("commands/plan.md"),
        "---\ndescription: command\n---\nPlan $ARGUMENTS",
    )
    .unwrap();
    let ctx = workspace::Context::discover(home, home, false).unwrap();
    assert!(ctx.block.contains("about-normal-skill"));
    assert!(!ctx.block.contains("about-private"));
    assert!(!ctx.block.contains("auto-load body"));
    assert!(ctx.commands.contains_key("private-a"));
    assert!(ctx.commands.contains_key("private-b"));
    assert_eq!(ctx.commands["plan"], "Plan $ARGUMENTS");
}
#[test]
fn workspace_index_preserves_names_while_excluding_ignored_and_dependency_files() {
    let t = tempfile::tempdir().unwrap();
    let cwd = t.path();
    fs::write(cwd.join(".gitignore"), "*.log\n").unwrap();
    for f in [
        "two words.txt",
        "naïve.rs",
        "ignored.log",
        "node_modules/sub/file",
        ".cache/x",
        ".git/HEAD",
    ] {
        let file = cwd.join(f);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "test").unwrap()
    }
    let files = workspace::snapshot(cwd);
    assert!(files.contains_key("two words.txt"));
    assert!(files.contains_key("naïve.rs"));
    for path in [
        "ignored.log",
        "node_modules/sub/file",
        ".cache/x",
        ".git/HEAD",
    ] {
        assert!(!files.contains_key(path))
    }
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

#[test]
fn interrupted_atomic_save_preserves_last_valid_file() {
    struct Interrupted;
    impl serde::Serialize for Interrupted {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("interrupted"))
        }
    }
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("session.json");
    let previous = json!({"id":"keep"});
    freehand::atomic(&file, &previous).unwrap();
    assert!(freehand::atomic(&file, &Interrupted).is_err());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&file).unwrap()).unwrap(),
        previous
    );
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);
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
#[test]
fn mcp_discovery_advertises_names_not_configuration() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    freehand::configure(home,|v|v["mcp_servers"]=json!({"example-docs":{"url":"https://example.org/private-path","headers":{"X-Test":"private-header"}}})).unwrap();
    let ctx = workspace::Context::discover(home, home, false).unwrap();
    assert!(ctx.block.contains("example-docs"));
    assert!(ctx.block.contains("mcp tools"));
    assert!(ctx.block.contains("mcp call"));
    assert!(!ctx.block.contains("private-header"));
    assert!(!ctx.block.contains("private-path"));
}
