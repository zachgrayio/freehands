use super::*;

#[tokio::test]
async fn fork_survives_parent_removal_without_inheriting_spend_or_undo() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let mut s = local(home);
    s.meta.code_mode = Some("bash".parse().expect("bash provider"));
    s.meta.calls = 3;
    s.meta.context = 900;
    s.meta.cost = 2.5;
    s.meta.input = 70;
    s.meta.cached = 20;
    s.meta.output = 50;
    s.meta.cost_unknown = true;
    let id = s.meta.id.clone();
    s.journal("user", "Original").await?;
    let path = s.dir.join("outputs/t001_c0.txt");
    fs::write(&path, "large output")?;
    let note = format!("[123 truncated; full output: {}]", path.display());
    s.record_tool(
        "tool".into(),
        "bash".parse().expect("bash provider"),
        "ls".into(),
        0,
        note.clone(),
        None,
    )
    .await?;
    s.push(user_message(
        "Original".into(),
        vec!["data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==".into()],
    ));
    s.push(json!({"type":"function_call","call_id":"call"}));
    s.push(tool_output("call", note));
    fs::write(s.dir.join("snapshots.json"), "private")?;
    fs::write(s.dir.join("outbox.md"), "not shared")?;
    let patch = uuid::Uuid::new_v4();
    fs::write(
        s.dir.join(format!("outputs/diff-{patch}.patch")),
        "[\"summary\",{\"private\":true}]\npatch",
    )?;
    s.save().await?;
    let mut child = Session::fork(home, &id[..8])?;
    let m = &child.meta;
    assert_ne!(m.id, id);
    assert_eq!(m.forked_from.as_ref(), Some(&id));
    assert_eq!(m.title, "Original (fork)");
    assert_eq!(
        (m.input, m.cached, m.output, m.calls, m.context),
        (0, 0, 0, 0, 900)
    );
    assert_eq!(m.cost, 0.);
    assert!(!m.cost_unknown);
    assert_eq!(m.code_mode, s.meta.code_mode);
    assert_eq!(child.items()[0], s.items()[0]);
    assert!(
        child.items()[2]["output"]
            .as_str()
            .expect("saved tool text")
            .contains(&m.id)
    );
    assert!(!child.dir.join("snapshots.json").exists());
    assert!(!child.dir.join("outbox.md").exists());
    let (title, body, undo) = journal::read_diff(&child.dir, &patch.to_string())?;
    assert_eq!((title.as_str(), body.as_str()), ("summary", "patch"));
    assert!(undo.is_empty());
    let child_id = m.id.clone();
    child.push(message("user", "new"));
    child.save().await?;
    assert_eq!(s.items().len(), 3);
    drop(child);
    drop(s);
    remove(home, &id)?;
    let reopened = Session::open(
        home,
        home,
        Mode::Local,
        String::new(),
        String::new(),
        Some(&child_id),
    )?;
    assert_eq!(reopened.items().len(), 4);
    assert_eq!(
        fs::read_to_string(reopened.dir.join("outputs/t001_c0.txt"))?,
        "large output"
    );
    assert!(fs::read_to_string(reopened.dir.join("journal.jsonl"))?.contains(&child_id));
    Ok(())
}

#[tokio::test]
async fn fork_during_tool_call_uses_prior_turn_and_journal() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let mut s = local(home);
    s.push(message("user", "complete"));
    s.journal("user", "complete").await?;
    s.save().await?;
    fs::write(s.dir.join("outputs/earlier"), "saved")?;
    let active = s.fork_boundary().await?;
    fs::write(s.dir.join("outputs/running"), "partial")?;
    s.journal("user", "unfinished").await?;
    s.push(message("user", "unfinished"));
    s.save().await?;
    s.push(json!({"type":"function_call","call_id":"pending"}));
    s.save_before_tools().await?;
    let fork = Session::fork(home, &s.meta.id)?;
    assert_eq!(fork.items(), &[message("user", "complete")]);
    assert!(!fork.dir.join(pending::FILE).exists());
    assert!(fork.dir.join("outputs/earlier").exists());
    assert!(!fork.dir.join("outputs/running").exists());
    assert!(!fs::read_to_string(fork.dir.join("journal.jsonl"))?.contains("unfinished"));
    assert!(s.dir.join(pending::FILE).exists());
    s.push(tool_output("pending", "result"));
    s.save().await?;
    drop(active);
    assert_eq!(Session::fork(home, &s.meta.id)?.items(), s.items());
    Ok(())
}

#[tokio::test]
async fn fork_api_branches_only_from_clean_response() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let mut s = Session::open(home, home, Mode::Api, "model".into(), "low".into(), None)?;
    s.meta.context = 123;
    s.accept("clean", vec![], true);
    s.save().await?;
    let _turn = s.fork_boundary().await?;
    s.meta.context = 456;
    s.accept("pending", vec![], false);
    s.save().await?;
    let mut child = Session::fork(home, &s.meta.id)?;
    assert_eq!(child.input()["previous_response_id"], "clean");
    assert_eq!(child.meta.context, 123);
    child.accept("other", vec![], true);
    assert_eq!(s.input()["previous_response_id"], "pending");
    Ok(())
}

#[tokio::test]
async fn fork_invalid_history_does_not_publish_a_child() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path();
    let mut s = local(home);
    s.save().await?;
    fs::write(s.dir.join("journal.jsonl"), "{partial")?;
    assert!(Session::fork(home, &s.meta.id).is_err());
    assert_eq!(fs::read_dir(home.join("sessions"))?.count(), 1);
    Ok(())
}
