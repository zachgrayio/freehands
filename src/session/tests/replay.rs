use super::*;

#[tokio::test]
async fn journal_replays_legacy_and_new_rows_without_exposing_tool_bodies_as_text() {
    use journal::Role;
    let home = tempfile::tempdir().expect("create tempdir");
    let s = local(home.path());
    let path = s.dir.join("journal.jsonl");
    fs::write(
        &path,
        "{\"role\":\"user\",\"text\":\"previous\"}\ninvalid\n",
    )
    .expect("write initial journal");
    assert!(
        matches!(journal::Entry::decode(r#"{"role":"tool","text":"legacy"}"#),
        Some(journal::Entry::Tool { exit: 0, output, .. }) if output.is_empty())
    );
    s.record_tool(
        "build".into(),
        "bash"
            .parse::<crate::shell::ToolMode>()
            .expect("provider ID"),
        "cargo build".into(),
        1,
        "long output".into(),
        None,
    )
    .await
    .expect("record tool entry");
    s.record_answer("line one\nline two".into())
        .await
        .expect("record assistant answer");
    s.journal("note", "extra")
        .await
        .expect("record journal note");

    let rows = fs::read_to_string(&path).expect("read journal");
    let tool: Value = serde_json::from_str(rows.lines().nth(2).expect("tool journal row"))
        .expect("parse tool journal row");
    assert!(tool["ts"].is_u64());
    assert_eq!(tool["exit"], 1);
    journal::replay(&s.dir, &Default::default(), |role, _, command, output| {
        if matches!(role, Role::Tool) {
            assert_eq!((command, output), ("cargo build", "long output"));
        }
    })
    .expect("replay journal");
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
    .expect("replay journal text");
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
    let mut lines = journal::lines(&s.dir).await?.expect("journal line stream");
    assert!(
        matches!(journal::Entry::decode(&lines.next().await.expect("first journal line")?),Some(journal::Entry::User { text, images: Some(images) }) if text == "before" && images == ["data:image/png;base64,AA=="])
    );
    assert!(
        matches!(journal::Entry::decode(&lines.next().await.expect("second journal line")?),Some(journal::Entry::Assistant { text }) if text == "after")
    );
    assert!(lines.next().await.is_none());
    Ok(())
}
