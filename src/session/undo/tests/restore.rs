use super::*;

#[tokio::test]
async fn modified_deleted_added_unicode_binary_and_two_undos() -> Result<()> {
    let p = Project::new()?;
    p.write("说明 [1].md", "old\n");
    p.write("gone", "removed");
    p.write("binary", b"\0a");
    let one = p.start().await?;
    p.write("说明 [1].md", "new\n");
    p.write("added", "");
    p.write("binary", b"\0b");
    fs::remove_file(p.path("gone"))?;
    let diff = one.finish().await?;
    assert_eq!(diff.actions.len(), 4, "{}", diff.text);
    assert!(diff.text.contains("M 说明 [1].md +1 -1\n@@") && diff.text.contains("Binary files"));
    let two = p.start().await?;
    p.write("added", "second");
    two.finish().await?;
    p.undo().await?;
    assert_eq!(p.read("added"), "");
    p.undo().await?;
    assert!(!p.path("added").exists());
    assert_eq!(p.read("说明 [1].md"), "old\n");
    assert_eq!(p.read("gone"), "removed");
    assert_eq!(fs::read(p.path("binary"))?, b"\0a");
    assert!(entries(&p.session.dir)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn undo_and_rewind_keep_other_lines_between_and_after_turns() -> Result<()> {
    let p = Project::new()?;
    let lines = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
    p.write("a", lines);
    p.write("b", "before");
    let one = p.start().await?;
    p.write("a", lines.replace("one", "agent"));
    let diff = one.finish().await?;
    p.write("a", p.read("a").replace("eight", "user8"));
    let two = p.start().await?;
    p.write("b", "after");
    two.finish().await?;
    p.write("a", p.read("a").replace("five", "user5"));
    let plan = p.repo.preview(Some(&one.start)).await?;
    assert!(plan.steps[0].kept && !plan.steps[1].kept && plan.conflicts().next().is_none());
    p.repo.undo(&plan, false).await?;
    assert_eq!(
        p.read("a"),
        lines.replace("eight", "user8").replace("five", "user5")
    );
    assert_eq!(p.read("b"), "before");
    assert!(diff.actions["M a"].apply(&p.session).await.is_err());
    Ok(())
}
#[tokio::test]
async fn conflicts_stop_whole_plan_force_and_put_back_only_conflicts() -> Result<()> {
    let p = Project::new()?;
    p.write("a", "original");
    p.write("b", "before");
    p.write("pic", b"\0one");
    let one = p.start().await?;
    p.write("a", "agent");
    p.write("new", "created");
    p.write("pic", b"\0two");
    one.finish().await?;
    p.write("a", "human");
    p.write("pic", b"\0three");
    p.write("new", "later");
    p.write("notes", "mine");
    let two = p.start().await?;
    p.write("b", "after");
    two.finish().await?;
    let plan = p.repo.preview(Some(&one.start)).await?;
    assert_eq!(plan.conflicts().collect::<Vec<_>>(), ["a", "new", "pic"]);
    assert!(p.repo.undo(&plan, false).await.is_err());
    assert_eq!(p.read("b"), "after");
    assert_eq!(entries(&p.session.dir)?.len(), 2);
    let recovery = p
        .repo
        .undo(&plan, true)
        .await?
        .expect("forced undo recovery");
    assert_eq!(p.read("b"), "before");
    assert_eq!(p.read("a"), "original");
    assert!(!p.path("new").exists());
    recovery.put_back(&p.repo).await?;
    assert_eq!(p.read("a"), "human");
    assert_eq!(p.read("b"), "before");
    assert_eq!(p.read("notes"), "mine");
    assert_eq!(p.read("new"), "later");
    Ok(())
}
#[tokio::test]
async fn selective_undo_keeps_new_edits_and_already_restored_files() -> Result<()> {
    let p = Project::new()?;
    p.write("a", "old\n2\n3\n4\n5\n");
    p.write("b", "old");
    let turn = p.start().await?;
    p.write("a", "new\n2\n3\n4\n5\n");
    p.write("b", "new");
    let diff = turn.finish().await?;
    p.write("a", "new\n2\n3\n4\nlater\n");
    diff.actions["M a"].apply(&p.session).await?;
    assert_eq!(p.read("a"), "old\n2\n3\n4\nlater\n");
    assert_eq!(p.read("b"), "new");
    p.write("b", "old");
    assert!(p.repo.preview(None).await?.steps.is_empty());
    Ok(())
}

#[tokio::test]
async fn rejecting_an_earlier_command_keeps_later_turn_edits_out_of_the_revised_patch() -> Result<()>
{
    let p = Project::new()?;
    let original = "first\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\nlast\n";
    let path = "a [1].txt";
    let key = "M a [1].txt";
    p.write(path, original);
    let turn = p.start().await?;
    let before = turn.boundary().await?;
    p.write(path, original.replace("first", "command one"));
    let one = turn.command(&before, false).await?;
    let before = turn.boundary().await?;
    p.write(path, p.read(path).replace("last", "command two\nextra"));
    turn.command(&before, false).await?;
    let full = turn.finish().await?;
    assert!(full.text.contains("+3 -2"));
    p.write(path, p.read(path).replace("7", "external"));
    let rejected = one.actions[key].apply(&p.session).await?;
    let remaining = rejected.remaining.expect("remaining turn diff");
    assert!(remaining.text.contains("+2 -1"));
    assert!(remaining.text.contains("+command two"));
    assert!(!remaining.text.contains("command one") && !remaining.text.contains("external"));
    assert!(full.actions[key].apply(&p.session).await.is_err());
    assert_eq!(
        p.read(path),
        original
            .replace("7", "external")
            .replace("last", "command two\nextra")
    );
    let plan = p.repo.preview(None).await?;
    assert_eq!(plan.steps.len(), 1);
    assert!(plan.steps[0].kept && !plan.steps[0].conflict);
    p.repo.undo(&plan, false).await?;
    assert_eq!(p.read(path), original.replace("7", "external"));
    Ok(())
}

#[tokio::test]
async fn successive_inline_undos_reach_zero_and_leave_other_file_actions_valid() -> Result<()> {
    let p = Project::new()?;
    let turn = p.start().await?;
    let from = turn.boundary().await?;
    p.write("a", "created\n");
    let add = turn.command(&from, false).await?;
    let from = turn.boundary().await?;
    p.write("a", "created\nupdated\n");
    p.write("b", "other");
    let edit = turn.command(&from, false).await?;
    let full = turn.finish().await?;
    let event = edit.actions["M a"].apply(&p.session).await?;
    let remaining = event.remaining.expect("remaining file diff");
    assert!(remaining.text.starts_with("A a +1 -0"));
    assert_eq!(p.read("a"), "created\n");
    let event = add.actions["A a"].apply(&p.session).await?;
    assert!(event.covers(&remaining.actions["A a"]) && event.remaining.is_none());
    assert!(!p.path("a").exists());
    p.write("a", "unrelated new file");
    full.actions["A b"].apply(&p.session).await?;
    assert!(!p.path("b").exists());
    assert!(p.repo.preview(None).await?.steps.is_empty());
    assert_eq!(p.read("a"), "unrelated new file");
    Ok(())
}
