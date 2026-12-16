use crate::atomic;
use std::path::Path;

use super::*;
fn local(home: &Path) -> Session {
    Session::open(home, home, Mode::Local, "model".into(), "low".into(), None).unwrap()
}
#[tokio::test]
async fn local_usage_survives_restart_but_not_a_changed_prefix_or_request() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    s.meta.compaction.enabled = true;
    let context = LocalContext::new("model", "instructions", "", &json!(["bash"]));
    s.push(message("user", "input"));
    s.meta
        .account(&json!({"input_tokens":90000,"output_tokens":10000}));
    s.checkpoint_usage(context, Some(90000)).await?;
    s.accept("id", &[message("assistant", "done")], true);
    s.save().await?;
    drop(s);
    let mut s = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )?;
    s.push(message("user", "next"));
    assert_eq!(s.meta.context, 90000);
    // 30 characters in the assistant message and 25 in the user message.
    assert_eq!(s.context_size(context).await?, 90014);
    for changed in [
        LocalContext::new("other", "instructions", "", &json!(["bash"])),
        LocalContext::new("model", "changed", "", &json!(["bash"])),
        LocalContext::new("model", "instructions", "changed", &json!(["bash"])),
        LocalContext::new("model", "instructions", "", &json!(["other"])),
    ] {
        assert!(s.context_size(changed).await? < 1000);
    }
    atomic(
        &s.dir.join("transcript.json"),
        &json!([message("user", "edited")]),
    )?;
    s.edits().await?;
    assert!(s.context_size(context).await? < 1000);
    Ok(())
}
#[tokio::test]
async fn missing_usage_does_not_move_the_measured_prefix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    s.meta.compaction.enabled = true;
    let context = LocalContext::new("model", "", "", &json!([]));
    s.push(message("user", "hello"));
    s.meta.account(&json!({"input_tokens":70000}));
    s.checkpoint_usage(context, Some(70000)).await?;
    s.accept("one", &[message("assistant", "ok")], true);
    s.push(message("user", "next"));
    s.meta.account(&Value::Null);
    s.checkpoint_usage(context, None).await?;
    s.accept("two", &[message("assistant", "reply")], true);
    assert_eq!(s.meta.context, 70000);
    assert_eq!(
        s.context_size(context).await?,
        context.size(s.items(), None)
    );
    Ok(())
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
async fn journal_replays_legacy_and_new_rows_without_exposing_tool_bodies_as_text() {
    use journal::Role;
    let home = tempfile::tempdir().unwrap();
    let s = local(home.path());
    let path = s.dir.join("journal.jsonl");
    fs::write(
        &path,
        "{\"role\":\"user\",\"text\":\"previous\"}\ninvalid\n",
    )
    .unwrap();
    assert!(
        matches!(journal::Entry::decode(r#"{"role":"tool","text":"legacy"}"#),
        Some(journal::Entry::Tool { exit: 0, output, .. }) if output.is_empty())
    );
    s.record_tool(
        "build".into(),
        "cargo build".into(),
        1,
        "long output".into(),
    )
    .await
    .unwrap();
    s.record_answer("line one\nline two".into()).await.unwrap();
    s.journal("note", "extra").await.unwrap();

    let rows = fs::read_to_string(&path).unwrap();
    let tool: Value = serde_json::from_str(rows.lines().nth(2).unwrap()).unwrap();
    assert!(tool["ts"].is_u64());
    assert_eq!(tool["exit"], 1);
    journal::replay(&s.dir, &Default::default(), |role, _, command, output| {
        if matches!(role, Role::Tool) {
            assert_eq!((command, output), ("cargo build", "long output"));
        }
    })
    .unwrap();
    assert_eq!(tool["output"], "long output");
    assert!(tool.get("images").is_none());

    let mut seen = Vec::new();
    journal::replay_text(&s.dir, &Default::default(), |role, text| {
        let name = match role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
            Role::Other(ref name) => name,
        };
        seen.push(format!("{name}: {text}"));
    })
    .unwrap();
    assert_eq!(
        seen,
        [
            "user: previous",
            "tool: build",
            "assistant: line one\nline two",
            "note: extra"
        ]
    );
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

#[tokio::test]
async fn escaped_journal_payload_cannot_break_subsequent_replay() -> anyhow::Result<()> {
    use futures_util::StreamExt;
    let tmp = tempfile::tempdir()?;
    let s = local(tmp.path());
    s.record_user("before".into(), vec!["data:image/png;base64,AA==".into()])
        .await?;
    let before = fs::read(s.dir.join("journal.jsonl"))?;
    assert!(s.record_answer("\0".repeat(6 << 20)).await.is_err());
    assert_eq!(fs::read(s.dir.join("journal.jsonl"))?, before);
    s.record_answer("after".into()).await?;
    let mut lines = journal::lines(&s.dir).await?.unwrap();
    assert!(
        matches!(journal::Entry::decode(&lines.next().await.unwrap()?),Some(journal::Entry::User { text, images: Some(images) }) if text == "before" && images == ["data:image/png;base64,AA=="])
    );
    assert!(
        matches!(journal::Entry::decode(&lines.next().await.unwrap()?),Some(journal::Entry::Assistant { text }) if text == "after")
    );
    assert!(lines.next().await.is_none());
    Ok(())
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

#[tokio::test]
async fn meter_keeps_wall_time_and_totals_when_resumed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    let started = crate::now() - 1200;
    s.meta.started = started;
    s.meta.model = "gpt-6.2-sol".into();
    s.meta
        .account(&json!({"input_tokens": 272000, "output_tokens": 300}));
    assert!((s.meta.cost - 0.547).abs() < 1e-10);
    s.save().await?;
    drop(s);
    let mut s = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "other".into(),
        "low".into(),
        Some(""),
    )?;
    assert_eq!(s.meta.started, started);
    s.meta.account(&json!({"input_tokens":272001,"input_tokens_details":{"cached_tokens":2000,"cache_write_tokens":1},"output_tokens":300}));
    assert!((s.meta.cost - (0.547 + 1.08 + 0.0004 + 0.000005 + 0.0045)).abs() < 1e-10);
    let line = s.meta.meter(s.meta.window());
    assert!(line.contains(
        "turn 2 | context 272001 / 1050000 tokens | total in 544001 (cached 2000) out 600"
    ));
    let minutes = line
        .rsplit_once(" | ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<f64>()?;
    assert!(minutes >= 20.);
    Ok(())
}

#[test]
fn model_settings_use_exact_ids_and_validate_custom_rates() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let cfg = dir.path().join("config.json");
    atomic(
        &cfg,
        &json!({"context_window": 400000, "model_overrides": {
            "custom": {"context_window": 350000,"pricing_per_token": {"input":1e-6,"cached_input":0.5e-6,"output":2e-6}}
        }}),
    )?;
    let mut s = local(dir.path());
    s.meta.model = "custom".into();
    assert_eq!(s.meta.window(), 350000);
    let usage = json!({"input_tokens": 1000,"input_tokens_details":{"cached_tokens": 100},"output_tokens":25});
    s.meta.account(&usage);
    assert!((s.meta.cost - 0.001).abs() < 1e-10);
    s.meta.model = "custom-2".into();
    assert_eq!(s.meta.window(), 400000);
    s.meta.account(&usage);
    assert!(s.meta.cost_unknown);
    atomic(
        &cfg,
        &json!({"pricing_per_token":{"input":1e-6,"cached_input":-1,"output":0}}),
    )?;
    assert!(
        Session::open(
            dir.path(),
            dir.path(),
            Mode::Local,
            "m".into(),
            "low".into(),
            None
        )
        .is_err()
    );
    Ok(())
}
