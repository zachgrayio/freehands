use super::*;

async fn fixture(count: usize) -> Result<Project> {
    fixture_format(count, false).await
}
async fn fixture_format(count: usize, sha256: bool) -> Result<Project> {
    let mut p = Project::new()?;
    p.session.save().await?;
    let dir = &p.repo.root;
    if sha256 {
        project_git(dir, &["init", "-q", "--object-format=sha256"]).await?;
    } else {
        init(dir).await?;
    }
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
    assert!(inline.text.contains("Unknown: tracked") && inline.text.contains("+ambiguous"));
    assert!(!inline.actions.contains_key("M tracked"));
    let summary = turn.finish().await?;
    assert_eq!(summary.actions.len(), 2);
    assert!(!summary.text.contains("added-") && !summary.text.contains("ambiguous"));
    assert!(!summary.text.contains("tracked"));
    let git = summary.git_updates[0].patch(&p.session.dir).await?;
    assert!(git.contains("+ambiguous") && git.contains("added-1"));
    assert!(!git.contains("earlier") && !git.contains("separate"));
    p.undo().await?;
    assert_eq!(p.read("tracked"), "ambiguous\n");
    assert_eq!(p.read("added-1"), "upstream\n");
    assert!(!p.path("earlier").exists() && !p.path("separate").exists());
    Ok(())
}

#[tokio::test]
async fn staged_merge_plus_edit_shows_read_only_mixed_patch() -> Result<()> {
    let p = fixture(3).await?;
    let turn = p.repo.clone().checkpoint_for("mixed", true).await?;
    let before = turn.boundary().await?;
    project_git(
        &p.repo.root,
        &["merge", "--no-ff", "--no-commit", "incoming"],
    )
    .await?;
    p.write("tracked", "extra\n");
    let (inline, obs) = turn
        .verified(&before, true, Some(&["tracked".into()]))
        .await?;
    assert!(inline.text.contains("Unknown: tracked") && inline.text.contains("+extra"));
    assert!(inline.actions.is_empty() && obs.edited.is_empty());
    Ok(())
}
#[tokio::test]
async fn staged_merge_survives_checks_and_only_rebases_incoming_changes() -> Result<()> {
    let p = fixture(31).await?;
    let dir = &p.repo.root;
    let turn = p.repo.clone().checkpoint_for("merge", true).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["merge", "--no-ff", "--no-commit", "incoming"]).await?;
    let (inline, obs) = turn.verified(&before, true, Some(&[])).await?;
    assert_eq!(obs.observed.len(), 31);
    assert!(inline.text.is_empty() && obs.edited.is_empty());
    assert!(command_paths(&p.session.dir, &obs.before, &obs.after)?.is_empty());
    let check = turn.boundary().await?;
    turn.verified(&check, true, Some(&[])).await?;
    let edit = turn.boundary().await?;
    p.write("local", "independent\n");
    project_git(dir, &["add", "local"]).await?;
    turn.verified(&edit, true, Some(&["local".into()])).await?;
    let commit = turn.boundary().await?;
    project_git(dir, &["commit", "-qm", "merge"]).await?;
    turn.verified(&commit, true, Some(&[])).await?;
    let summary = turn.finish().await?;
    assert_eq!(summary.git_updates.len(), 1);
    let patch = summary.git_updates[0].patch(&p.session.dir).await?;
    assert_eq!(patch.matches("@@ -").count(), 31);
    assert!(!patch.contains("independent"));
    assert!(!summary.text.contains("Unknown:") && summary.text.contains("independent"));
    assert_eq!(summary.actions.len(), 1);
    p.undo().await?;
    assert_eq!(p.read("tracked"), "incoming\n");
    assert!(!p.path("local").exists());
    Ok(())
}

#[tokio::test]
async fn staged_merge_recognizes_auto_merged_content_from_both_parents() -> Result<()> {
    staged_merge(false).await
}

#[tokio::test]
async fn staged_merge_sha256() -> Result<()> {
    staged_merge(true).await
}

async fn staged_merge(sha256: bool) -> Result<()> {
    let p = fixture_format(3, sha256).await?;
    let dir = &p.repo.root;
    commit_file(dir, "old\n2\n3\n4\n5\n6\nours\n").await?;
    // Diverge from a common multiline file, so the result matches neither parent.
    project_git(dir, &["checkout", "-qb", "other"]).await?;
    commit_file(dir, "theirs\n2\n3\n4\n5\n6\nours\n").await?;
    project_git(dir, &["checkout", "-q", "base"]).await?;
    commit_file(dir, "old\n2\n3\n4\n5\n6\nnew bottom\n").await?;
    let turn = p.repo.clone().checkpoint_for("divergent", true).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["merge", "--no-commit", "other"]).await?;
    let (_, obs) = turn.verified(&before, true, None).await?;
    assert!(obs.edited.is_empty());
    assert_eq!(p.read("tracked"), "theirs\n2\n3\n4\n5\n6\nnew bottom\n");
    project_git(dir, &["commit", "-qm", "merge"]).await?;
    let summary = turn.finish().await?;
    assert_eq!(summary.git_updates.len(), 1);
    assert!(summary.text.is_empty() && summary.actions.is_empty());
    let turn = p.start().await?;
    p.write("tracked", "post-merge edit\n");
    turn.finish().await?;
    p.undo().await?;
    assert_eq!(p.read("tracked"), "theirs\n2\n3\n4\n5\n6\nnew bottom\n");
    Ok(())
}

#[tokio::test]
async fn staged_merge_does_not_claim_conflict_resolution_or_modified_incoming_file() -> Result<()> {
    let p = fixture(4).await?;
    let dir = &p.repo.root;
    commit_file(dir, "ours\n").await?;
    let turn = p.repo.clone().checkpoint_for("resolve", true).await?;
    let before = turn.boundary().await?;
    assert!(
        project_git(dir, &["merge", "--no-commit", "incoming"])
            .await
            .is_err()
    );
    assert!(dir.join(".git/MERGE_HEAD").exists());
    let (_, obs) = turn.verified(&before, true, Some(&[])).await?;
    assert!(obs.edited.is_empty());
    let resolve = turn.boundary().await?;
    p.write("tracked", "resolved\n");
    p.write("added-1", "revised\n");
    project_git(dir, &["add", "tracked", "added-1"]).await?;
    turn.verified(&resolve, true, Some(&["tracked".into(), "added-1".into()]))
        .await?;
    let commit = turn.boundary().await?;
    project_git(dir, &["commit", "-qm", "resolve"]).await?;
    turn.verified(&commit, true, Some(&[])).await?;
    let summary = turn.finish().await?;
    assert_eq!(summary.git_updates.len(), 1);
    let patch = summary.git_updates[0].patch(&p.session.dir).await?;
    assert!(!patch.contains("tracked") && !patch.contains("added-1"));
    assert!(patch.contains("added-2") && patch.contains("added-3"));
    assert!(
        summary.text.contains("resolved") && summary.text.contains("revised"),
        "{}",
        summary.text
    );
    assert!(summary.actions.is_empty());
    Ok(())
}

#[tokio::test]
async fn aborted_merge_leaves_no_git_update_or_stale_claims() -> Result<()> {
    let p = fixture(4).await?;
    let dir = &p.repo.root;
    let turn = p.repo.clone().checkpoint_for("abort", true).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["merge", "--no-ff", "--no-commit", "incoming"]).await?;
    turn.verified(&before, true, Some(&[])).await?;
    let abort = turn.boundary().await?;
    project_git(dir, &["merge", "--abort"]).await?;
    let (inline, obs) = turn.verified(&abort, true, None).await?;
    assert!(inline.text.is_empty() && obs.edited.is_empty());
    let edit = turn.boundary().await?;
    p.write("tracked", "mine\n");
    turn.verified(&edit, true, Some(&["tracked".into()]))
        .await?;
    let summary = turn.finish().await?;
    assert!(summary.git_updates.is_empty());
    assert_eq!(summary.actions.len(), 1);
    p.undo().await?;
    assert_eq!(p.read("tracked"), "old\n");
    Ok(())
}

#[tokio::test]
async fn quitting_a_merge_and_committing_as_one_parent_is_not_a_git_update() -> Result<()> {
    let p = fixture(3).await?;
    let dir = &p.repo.root;
    let turn = p.repo.clone().checkpoint_for("quit", true).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["merge", "--no-ff", "--no-commit", "incoming"]).await?;
    turn.verified(&before, true, Some(&[])).await?;
    let commit = turn.boundary().await?;
    project_git(dir, &["merge", "--quit"]).await?;
    project_git(dir, &["commit", "-qm", "ordinary commit"]).await?;
    turn.verified(&commit, true, Some(&[])).await?;
    let summary = turn.finish().await?;
    assert!(summary.git_updates.is_empty() && summary.actions.is_empty());
    assert!(summary.text.contains("tracked"));
    Ok(())
}

#[tokio::test]
async fn rebase_overlap_keeps_verified_patches_without_claiming_the_paths() -> Result<()> {
    let mut p = Project::new()?;
    p.session.save().await?;
    let dir = &p.repo.root;
    init(dir).await?;
    // Ten paths merge cleanly. One is also formatted after the conflict.
    let write_files = |top: &str, bottom: &str| {
        for i in 0..10 {
            p.write(
                &format!("file {i}"),
                format!("{top}\n2\n3\n4\n5\n6\n{bottom}\n"),
            );
        }
    };
    write_files("top", "bottom");
    project_git(dir, &["add", "."]).await?;
    commit_file(dir, "original\n").await?;
    project_git(dir, &["branch", "topic"]).await?;
    write_files("upstream", "bottom");
    p.write("incoming", "only upstream\n");
    project_git(dir, &["add", "."]).await?;
    commit_file(dir, "theirs\n").await?;
    project_git(dir, &["branch", "updated"]).await?;
    project_git(dir, &["checkout", "-q", "topic"]).await?;
    write_files("top", "local");
    p.write("tracked", "ours\n");
    let turn = p.repo.clone().checkpoint_for("rebase", true).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["commit", "-qam", "topic"]).await?;
    turn.verified(&before, true, None).await?;
    let before = turn.boundary().await?;
    assert!(project_git(dir, &["rebase", "updated"]).await.is_err());
    assert!(p.read("tracked").contains("<<<<<<<"));
    let (inline, observed) = turn.verified(&before, true, None).await?;
    assert!(observed.edited.is_empty() && inline.actions.is_empty());
    let before = turn.boundary().await?;
    p.write("tracked", "resolved\n");
    project_git(dir, &["add", "tracked"]).await?;
    turn.verified(&before, true, None).await?;
    let before = turn.boundary().await?;
    project_git(dir, &["-c", "core.editor=:", "rebase", "--continue"]).await?;
    turn.verified(&before, true, None).await?;
    let before = turn.boundary().await?;
    p.write("file 9", "upstream\n2\n3\n4\n5\n6\nformatted\n");
    turn.verified(&before, true, None).await?;

    let diff = turn.finish().await?;
    assert_eq!(diff.git_updates.len(), 1);
    let update: GitUpdate = serde_json::from_slice(&serde_json::to_vec(&diff.git_updates[0])?)?;
    let patch = update.patch(&p.session.dir).await?;
    assert_eq!(patch.matches("@@ -").count(), 12, "{patch}");
    assert!(patch.contains("+<<<<<<<") && patch.contains("+upstream"));
    assert!(!patch.contains("+resolved") && !patch.contains("+formatted"));
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(p.session.dir.join("snapshots.json"))?)?;
    let owners = saved[0]["evidence"]["ownership"]
        .as_object()
        .expect("saved owners");
    assert_eq!(owners.len(), 11);
    assert!(owners.values().all(|owner| owner == "Unknown"));
    assert!(diff.actions.is_empty() && diff.peer_notices.is_empty());
    assert!(p.repo.preview(None).await?.steps.is_empty());
    assert!(
        !diff.text.contains("Unknown:") && !diff.text.contains("file 0"),
        "{}",
        diff.text
    );
    assert_eq!(diff.text.matches("@@ -").count(), 2);
    assert!(diff.text.contains("+resolved") && diff.text.contains("+formatted"));
    assert_eq!(p.repo.changes(false, "").await?, *diff.text);
    // A later unexplained change to the same path is not covered by Git.
    p.write("file 0", "external\n");
    assert_eq!(
        p.repo.changes(false, "file 0").await?.trim(),
        "Unknown: file 0"
    );
    Ok(())
}

#[tokio::test]
async fn git_overlap_does_not_relabel_a_peer_or_an_unclaimed_write() -> Result<()> {
    let p = fixture(2).await?;
    let peer = p.peer().await?;
    let turn = p.repo.clone().checkpoint_for("mixed", true).await?;
    let before = turn.boundary().await?;
    project_git(&p.repo.root, &["merge", "--ff-only", "incoming"]).await?;
    p.write("tracked", "mixed\n");
    p.write("unclaimed", "unknown\n");
    turn.verified(&before, true, Some(&[])).await?;

    let remote = Snapshots::new(&peer)?.checkpoint_for("peer", true).await?;
    let before = remote.boundary().await?;
    p.write("theirs", "peer\n");
    remote
        .verified(&before, true, Some(&["theirs".into()]))
        .await?;
    remote.finish().await?;
    let diff = turn.finish().await?;
    assert_eq!(diff.text.lines().count(), 2, "{}", diff.text);
    assert!(!diff.text.contains("tracked"));
    assert!(diff.text.contains("Unknown: unclaimed"));
    assert!(
        diff.text
            .contains(&format!("Peer {} edited theirs", &peer.meta.id[..8]))
    );
    assert!(diff.actions.is_empty());
    Ok(())
}
