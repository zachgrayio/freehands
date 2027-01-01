//! Transcript edits, recovery and writer ownership.
mod fork;
mod replay;
mod usage;

use crate::atomic;
use std::path::Path;

use super::*;
// Session recovery operates on persisted Responses items, independent of
// how the composer represents image positions in a draft.
fn image_message(label: &str) -> Value {
    json!({"type":"message", "role":"user", "content":[
        {"type":"input_text", "text":label},
        {"type":"input_image", "image_url":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="}
    ]})
}

fn local(home: &Path) -> Session {
    Session::open(home, home, Mode::Local, "model".into(), "low".into(), None)
        .expect("open local test session")
}

#[tokio::test]
async fn self_edit_cannot_remove_the_call_that_writes_it() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let mut s = local(dir.path());
    s.push(message("user", "clean context"));
    s.push(json!({"type":"function_call","call_id":"active"}));
    s.save().await.expect("save session");
    atomic(
        &s.dir.join("transcript.json"),
        &json!([message("user", "summary")]),
    )
    .expect("write edited transcript");
    s.push(tool_output("active", "done"));
    let before = s.input();
    assert!(
        s.edits()
            .await
            .expect("check edits")
            .expect("invalid edit warning")
            .contains("Invalid")
    );
    assert_eq!(s.input(), before);
    assert!(!s.rollback());
}

#[tokio::test]
async fn resume_repairs_orphans_even_when_last_good_is_corrupt() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let mut s = local(dir.path());
    s.push(tool_output("gone", "orphan"));
    s.push(json!({"type":"function_call","call_id":"valid"}));
    s.push(tool_output("valid", "keep"));
    s.push(tool_output("valid", "duplicate"));
    s.push(message("user", "continue"));
    s.save().await.expect("save session");
    drop(s);
    let mut s = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        Some(""),
    )
    .expect("reopen session");
    s.edits().await.expect("check edits after reopen");
    let input = s.input();
    assert_eq!(input["input"].as_array().expect("input array").len(), 3);
    assert_eq!(input["input"][1], tool_output("valid", "keep"));
    assert_eq!(input["input"][2], message("user", "continue"));
}

#[tokio::test]
async fn successive_edits_keep_one_recovery_history_with_new_input() {
    let home = tempfile::tempdir().expect("create tempdir");
    let mut s = local(home.path());
    let path = s.dir.join("transcript.json");
    s.push(message("user", "original"));
    s.push(json!({"type":"function_call","call_id":"a"}));
    s.save().await.expect("save session");
    s.push(tool_output("a", "result"));
    atomic(&path, &json!([{"type":"function_call","call_id":"a"}]))
        .expect("write first transcript edit");
    s.edits().await.expect("apply first transcript edit");
    s.save().await.expect("save after first edit");
    s.push(message("user", "follow-up"));
    atomic(&path, &[message("user", "replacement")]).expect("write second transcript edit");
    s.edits().await.expect("apply second transcript edit");
    assert_eq!(
        s.items(),
        [message("user", "replacement"), message("user", "follow-up")]
    );
    s.save().await.expect("save after second edit");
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
    let good: Value = serde_json::from_slice(
        &fs::read(s.dir.join("last_good.json")).expect("read last_good.json"),
    )
    .expect("parse last_good.json");
    assert_eq!(
        good["items"].as_array().expect("last_good items array"),
        s.items()
    );
}

#[tokio::test]
async fn interrupted_batch_is_repaired_without_exposing_calls_to_the_editor() {
    let home = tempfile::tempdir().expect("create tempdir");
    let mut s = local(home.path());
    s.push(message("user", "run once"));
    s.save().await.expect("save session");
    let path = s.dir.join("transcript.json");
    let prefix = fs::read(&path).expect("read transcript");
    s.accept(
        "response",
        [json!({"type":"function_call","call_id":"active"})],
        false,
    );
    s.save_before_tools().await.expect("save before tools");
    assert_eq!(
        fs::read(&path).expect("read transcript after save_before_tools"),
        prefix
    );
    atomic(&path, &[message("user", "uncommitted edit")]).expect("write uncommitted edit");
    drop(s);

    let mut resumed = Session::open(
        home.path(),
        home.path(),
        Mode::Local,
        String::new(),
        String::new(),
        Some(""),
    )
    .expect("reopen interrupted session");
    assert!(
        resumed
            .edits()
            .await
            .expect("check edits on resumed session")
            .is_none()
    );
    let items = resumed.items();
    assert_eq!(items[0], message("user", "run once"));
    assert_eq!(items[1]["call_id"], "active");
    assert_eq!(
        items[2],
        tool_output("active", "[interrupted before completion]")
    );
    assert!(!resumed.rollback());
    resumed.save().await.expect("save resumed session");
    assert_eq!(
        fs::read(&path).expect("read transcript"),
        fs::read(resumed.dir.join("last_good.json")).expect("read last_good.json")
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

#[tokio::test]
async fn notebook_tool_change_preserves_self_edits_and_corrects_rollback_prefix() -> Result<()> {
    let bash = "bash".parse().expect("mode");
    let ocaml = "ocaml".parse().expect("mode");
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    let original = "<context>\n<environment>cwd: old\nos: linux\nshell: bash -lc</environment>\n<skills>saved</skills>\n</context>";
    let current = original.replace("shell: bash -lc", "tool: OCaml notebook");
    s.begin_turn(original, bash);
    s.save().await?;
    atomic(
        &s.dir.join("transcript.json"),
        &json!([
            {"type":"message", "role":"developer", "content":original.replace("saved", "edited")},
            message("user", original)
        ]),
    )?;
    assert!(s.edits().await?.is_some());
    s.begin_turn(&current, ocaml);
    assert_eq!(s.items()[0]["content"], current.replace("saved", "edited"));
    assert_eq!(s.items()[1], message("user", original));
    assert!(s.rollback());
    assert_eq!(s.items(), &[message("developer", current)]);
    Ok(())
}

#[test]
fn notebook_legacy_api_corrects_missing_tool_and_retries_after_interrupt() -> Result<()> {
    let ocaml = "ocaml".parse().expect("mode");
    let dir = tempfile::tempdir()?;
    let mut s = Session::open(
        dir.path(),
        dir.path(),
        Mode::Api,
        "model".into(),
        "low".into(),
        None,
    )?;
    s.accept("legacy", vec![], true);
    let context = "<context>\n<environment>tool: OCaml notebook</environment>\n</context>";
    s.begin_turn(context, ocaml);
    assert_eq!(s.items().len(), 1);
    s.accept("partial", vec![], false);
    s.interrupt();
    s.begin_turn(context, ocaml);
    assert_eq!(s.items().len(), 1);
    assert_eq!(s.input()["previous_response_id"], "legacy");
    s.accept("done", vec![], true);
    s.begin_turn(context, ocaml);
    assert!(s.items().is_empty());
    Ok(())
}

#[tokio::test]
async fn context_browser_deletes_pairs_and_preserves_original_across_reopen() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut s = local(tmp.path());
    let user = message("user", "question");
    let answer = message("assistant", "answer");
    s.push(user.clone());
    s.push(json!({"type":"function_call","call_id":"test"}));
    s.push(tool_output("test", "output"));
    s.push(answer.clone());
    s.save().await?;
    let before = s.input();
    let first = s.transcript.fingerprint.expect("mirrored");
    s.remove_context_item(2, first).await?;
    assert_eq!(s.items(), &[user.clone(), answer]);
    assert!(s.remove_context_item(1, first).await.is_err());
    s.remove_context_item(1, s.transcript.fingerprint.expect("saved"))
        .await?;
    let id = s.meta.id.clone();
    drop(s);
    let mut reopened = Session::open(
        tmp.path(),
        tmp.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        Some(&id),
    )?;
    assert_eq!(reopened.items(), &[user]);
    assert!(reopened.rollback());
    assert_eq!(reopened.input(), before);
    Ok(())
}

#[tokio::test]
async fn context_browser_never_overwrites_external_edits() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut s = local(tmp.path());
    s.push(message("user", "first"));
    s.save().await?;
    let before = s.input();
    let path = s.dir.join("transcript.json");
    let external = json!([message("user", "changed")]);
    atomic(&path, &external)?;
    assert!(
        s.remove_context_item(0, s.transcript.fingerprint.expect("saved"))
            .await
            .is_err()
    );
    assert_eq!(s.input(), before);
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(path)?)?,
        external
    );
    Ok(())
}

#[tokio::test]
async fn bad_image_on_resume_uses_recovery_history_with_followups() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut s = local(home.path());
    let first = message("user", "original");
    let retry = message("user", "retry");
    s.push(first.clone());
    s.push(retry.clone());
    s.save().await?;
    let bad = json!({"role":"user","content":[{"type":"input_image","image_url":"data:image/jpeg;base64,"}]});
    atomic(
        &s.dir.join("transcript.json"),
        &json!({"items":[first,bad,retry]}),
    )?;
    let restored = store::load_transcript(&s.dir)?;
    assert_eq!(restored.items.as_slice(), [first, retry]);
    assert!(restored.fallback.is_none());
    Ok(())
}

#[tokio::test]
async fn appended_image_keeps_reasoning_prefix_and_resume_rollback() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut s = local(home.path());
    let user = message("user", "inspect");
    s.push(user.clone());
    s.save().await?;
    let image = image_message("IMG-1");
    let path = s.dir.join("transcript.json");
    s.accept(
        "resp",
        [
            json!({"type":"message","role":"assistant","phase":"commentary","content":[]}),
            json!({"type":"reasoning","encrypted_content":"opaque"}),
            json!({"type":"function_call","call_id":"a"}),
            json!({"type":"function_call","call_id":"b"}),
        ],
        false,
    );
    s.save_before_tools().await?;
    atomic(&path, &json!({"items":[user,image]}))?;
    s.push(tool_output("a", "done"));
    s.push(tool_output("b", "done"));
    let original = s.items().to_vec();
    assert_eq!(s.edits().await?, Some("Loaded edited transcript"));
    assert!(
        s.items().starts_with(&original),
        "append changed the reasoning prefix"
    );
    assert_eq!(s.items().last(), Some(&image));
    let note = message("developer", "loaded");
    s.push(note.clone());
    s.save().await?;
    drop(s);
    let mut s = Session::open(
        home.path(),
        home.path(),
        Mode::Local,
        String::new(),
        String::new(),
        Some(""),
    )?;
    assert_eq!(s.items()[original.len()], image);
    assert!(s.rollback(), "expected a pending edit on resume");
    assert_eq!(s.items(), [original, vec![note]].concat());
    Ok(())
}

#[tokio::test]
async fn appended_checkpoints_match_fresh_json_and_notice_private_base_changes() -> Result<()> {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    let live = s.dir.join("transcript.json");
    let good = s.dir.join("last_good.json");
    s.push(message("user", "payload 🐾\n".repeat(9000)));
    s.save().await?;
    for id in ["a", "b", "c"] {
        s.push(json!({"type":"function_call", "call_id":id, "arguments":"\"quoted\""}));
        s.save_before_tools().await?;
        assert!(s.edits().await?.is_none());
        s.push(tool_output(id, "long\nline\t🦀".repeat(2400)));
        s.save_after_tools().await?;
        assert!(s.transcript.cache.is_some());
        let bytes = serde_json::to_vec_pretty(&json!({"items":s.items()}))?;
        assert!(fs::read(&live)? == bytes);
        assert!(fs::read(&good)? == bytes);
        assert_eq!(
            s.transcript.fingerprint,
            Some(Sha256::digest(&bytes).into())
        );
        assert!(!s.dir.join(pending::FILE).exists());
    }
    // A same-length overwrite of the private file requires a full pending
    // checkpoint. It must refer to the real on-disk base, not the cached one.
    let original = fs::read_to_string(&good)?;
    let foreign = original.replacen("payload", "changed", 1);
    fs::write(&good, &foreign)?;
    s.push(json!({"type":"function_call", "call_id":"d"}));
    s.save_before_tools().await?;
    let pending: Value = serde_json::from_slice(&fs::read(s.dir.join(pending::FILE))?)?;
    assert_eq!(pending["full"], true);
    assert_eq!(pending["base"], json!(Sha256::digest(foreign).to_vec()));
    // A live edit cannot leak the obsolete cache into its rollback image.
    fs::write(&live, original.replacen("payload", "revised", 1))?;
    s.push(tool_output("d", "result"));
    assert!(s.edits().await?.is_some());
    s.save_after_tools().await?;
    assert!(s.transcript.cache.is_none());
    assert!(fs::read_to_string(&live)?.contains("revised"));
    assert!(!fs::read_to_string(&good)?.contains("revised"));
    assert!(s.rollback());
    assert_eq!(s.items().last(), Some(&tool_output("d", "result")));
    Ok(())
}

#[tokio::test]
async fn tool_cache_is_transient_and_bounded() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    s.push(message("user", "before"));
    s.save_after_tools().await?;
    assert!(s.transcript.cache.is_some());
    s.push(message("assistant", "done"));
    s.save().await?;
    assert!(s.transcript.cache.is_none());
    s.push(message("user", "z".repeat(12 << 20)));
    s.save_after_tools().await?;
    assert!(s.transcript.cache.is_none());
    assert!(s.edits().await?.is_none());
    Ok(())
}

#[test]
fn pasted_images_keep_surrounding_unicode_text() {
    let text = "界[Image 2] vs [Image 1]?";
    let item = user_message(
        text.into(),
        vec![
            ("界[Image 2]".len(), "b".into()),
            (text.len() - 1, "a".into()),
        ],
    );
    assert_eq!(
        item["content"],
        json!([
            {"type":"input_text","text":"界[Image 2]"}, {"type":"input_image","image_url":"b"},
            {"type":"input_text","text":" vs [Image 1]"}, {"type":"input_image","image_url":"a"},
            {"type":"input_text","text":"?"}
        ])
    );
}
