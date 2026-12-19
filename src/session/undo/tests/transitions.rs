use super::*;

async fn fixture(count: usize) -> Result<Project> {
    let mut p = Project::new()?;
    p.session.save().await?;
    let dir = &p.repo.root;
    init(dir).await?;
    commit_file(dir, "old\n").await?;
    project_git(dir, &["branch", "base"]).await?;
    for i in 1..count {
        p.write(&format!("added-{i}"), "upstream\n");
    }
    project_git(dir, &["add", "."]).await?;
    commit_file(dir, "incoming\n").await?;
    project_git(dir, &["branch", "incoming"]).await?;
    project_git(dir, &["checkout", "-q", "base"]).await?;
    Ok(p)
}

#[tokio::test]
async fn fast_forward_then_edit_and_commit_keeps_upstream_on_undo() -> Result<()> {
    let p = fixture(48).await?;
    let dir = &p.repo.root;
    p.write("dirty", "existing\n");
    let turn = p.repo.clone().checkpoint_for("pull", true).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["merge", "--ff-only", "incoming"]).await?;
    let (inline, obs) = turn
        .verified(&before, true, Some(&["tracked".into()]))
        .await?;
    assert_eq!(obs.observed.len(), 48);
    assert!(command_paths(&p.session.dir, &obs.before, &obs.after)?.is_empty());
    assert!(obs.edited.is_empty() && inline.text.is_empty() && inline.edits.is_none());
    let before = turn.boundary().await?;
    p.write("tracked", "mine\n");
    turn.verified(&before, true, Some(&["tracked".into()]))
        .await?;
    project_git(dir, &["commit", "-qam", "own edit"]).await?;
    let summary = turn.finish().await?;
    assert_eq!(summary.git_updates.len(), 1);
    assert_eq!(
        summary.git_updates[0]
            .patch(&p.session.dir)
            .await?
            .matches("@@ -")
            .count(),
        48
    );
    assert!(
        summary.text.contains("-incoming\n+mine"),
        "{}",
        summary.text
    );
    assert_eq!(summary.actions.len(), 1);
    p.undo().await?;
    assert_eq!(p.read("tracked"), "incoming\n");
    assert_eq!(p.read("dirty"), "existing\n");
    assert!(p.path("added-47").exists());
    Ok(())
}

#[tokio::test]
async fn external_fast_forward_then_selective_undo() -> Result<()> {
    let p = fixture(45).await?;
    let turn = p.repo.clone().checkpoint_for("external", true).await?;
    project_git(&p.repo.root, &["merge", "--ff-only", "incoming"]).await?;
    let before = turn.boundary().await?;
    p.write("tracked", "mine\n");
    let (inline, obs) = turn
        .verified(&before, true, Some(&["tracked".into()]))
        .await?;
    assert_eq!(obs.edited, ["tracked"]);
    assert!(inline.edits.is_some());
    let summary = turn.finish().await?;
    assert_eq!(summary.git_updates.len(), 1);
    assert!(
        summary.git_updates[0]
            .title
            .starts_with("External Git update · base")
    );
    assert!(summary.external.is_empty() && !summary.text.contains("added-"));
    let saved = p.repo.changes(false, "").await?;
    assert_eq!(saved, *summary.text);
    let action = &summary.actions["M tracked"];
    action.apply(&p.session).await?;
    assert_eq!(p.read("tracked"), "incoming\n");
    assert!(p.repo.changes(false, "").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn checkout_exposes_five_ignored_files_but_only_discloses_git_changes() -> Result<()> {
    let p = fixture(76).await?;
    let dir = &p.repo.root;
    p.write(".gitignore", ".idea/\n");
    project_git(dir, &["add", ".gitignore"]).await?;
    project_git(dir, &["commit", "-qm", "ignore IDE"]).await?;
    fs::create_dir(p.path(".idea"))?;
    for i in 0..5 {
        p.write(&format!(".idea/{i}.xml"), "private\n");
    }
    let turn = p.repo.clone().checkpoint_for("switch", true).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["checkout", "-q", "incoming"]).await?;
    let (inline, obs) = turn.verified(&before, true, Some(&[])).await?;
    assert_eq!(obs.observed.len(), 82);
    assert!(inline.text.is_empty() && obs.edited.is_empty());
    let summary = turn.finish().await?;
    assert!(summary.text.is_empty(), "{}", summary.text);
    assert!(summary.external.is_empty() && summary.actions.is_empty());
    let update = &summary.git_updates[0];
    assert!(update.title.contains("base") && update.title.contains("incoming"));
    let patch = update.patch(&p.session.dir).await?;
    assert!(!patch.contains(".xml") && !patch.contains("private"));
    assert_eq!(patch.matches("@@ -").count(), 77);
    Ok(())
}

#[tokio::test]
#[ignore = "large real-worktree regression; run explicitly to exercise both update sources"]
async fn five_thousand_incoming_files_do_not_inflate_turn_changes() -> Result<()> {
    let p = fixture(5000).await?;
    let dir = &p.repo.root;
    for external in [false, true] {
        project_git(dir, &["reset", "--hard", "incoming~1"]).await?;
        let turn = p.repo.clone().checkpoint_for("bulk", true).await?;
        let before = turn.boundary().await?;
        project_git(dir, &["merge", "--ff-only", "incoming"]).await?;
        if !external {
            let (inline, obs) = turn.verified(&before, true, Some(&[])).await?;
            assert_eq!(obs.observed.len(), 5000);
            assert!(obs.edited.is_empty() && inline.text.is_empty());
        }
        let edit = turn.boundary().await?;
        p.write("added-42", "local\n");
        turn.verified(&edit, true, Some(&["added-42".into()]))
            .await?;
        let summary = turn.finish().await?;
        assert_eq!(summary.git_updates.len(), 1);
        assert_eq!(summary.actions.len(), 1);
        assert!(summary.external.is_empty());
        assert_eq!(summary.text.matches("@@ -").count(), 1);
        assert!(!summary.text.contains("Unknown:"));
        p.undo().await?;
        assert_eq!(p.read("added-42"), "upstream\n");
        assert_eq!(p.read("tracked"), "incoming\n");
    }
    Ok(())
}

#[tokio::test]
async fn mixed_fast_forward_keeps_independent_edits_and_withholds_ambiguous_overlap() -> Result<()>
{
    let p = fixture(5).await?;
    let turn = p.repo.clone().checkpoint_for("mixed", true).await?;
    let before = turn.boundary().await?;
    p.write("earlier", "mine\n");
    turn.verified(&before, true, Some(&["earlier".into()]))
        .await?;
    let before = turn.boundary().await?;
    project_git(&p.repo.root, &["merge", "--ff-only", "incoming"]).await?;
    p.write("tracked", "ambiguous\n");
    p.write("separate", "also mine\n");
    let (inline, obs) = turn
        .verified(&before, true, Some(&["tracked".into(), "separate".into()]))
        .await?;
    assert_eq!(obs.edited, ["separate"]);
    assert!(!inline.text.contains("tracked"));
    let summary = turn.finish().await?;
    assert_eq!(summary.actions.len(), 2);
    assert!(!summary.text.contains("added-") && !summary.text.contains("ambiguous"));
    assert!(summary.text.contains("tracked"));
    p.undo().await?;
    assert_eq!(p.read("tracked"), "ambiguous\n");
    assert_eq!(p.read("added-1"), "upstream\n");
    assert!(!p.path("earlier").exists() && !p.path("separate").exists());
    Ok(())
}
