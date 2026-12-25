use super::*;

#[tokio::test]
async fn private_objects_leave_project_staged_and_dirty_files_alone() -> Result<()> {
    let p = Project::new()?;
    let root = &p.repo.root;
    init(root).await?;
    commit_file(root, "initial").await?;
    p.write("other", "staged");
    project_git(root, &["add", "other"]).await?;
    p.write("other", "unstaged");
    let index = fs::read(p.path(".git/index"))?;
    let head = project_git(root, &["rev-parse", "HEAD"]).await?;
    let one = p.start().await?;
    one.finish().await?;
    assert!(!p.repo.git.join("objects/info/alternates").exists());
    let blob = project_git(root, &["rev-parse", "HEAD:tracked"]).await?;
    let db = git2::Repository::open_bare(&p.repo.git)?;
    assert!(db.odb()?.exists(git2::Oid::from_str(blob.trim())?));
    let s = Session::open(
        p._tmp.path(),
        root,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    let b = Snapshots::new(&s)?;
    assert_eq!(p.repo.git, b.git);
    let two = b.clone().checkpoint("second").await?;
    p.write("tracked", "edited");
    two.finish().await?;
    let plan = b.preview(None).await?;
    b.undo(&plan, false).await?;
    assert_eq!(p.read("tracked"), "initial");
    assert_eq!(p.read("other"), "unstaged");
    assert_eq!(fs::read(p.path(".git/index"))?, index);
    assert_eq!(project_git(root, &["rev-parse", "HEAD"]).await?, head);
    assert_eq!(entries(&p.session.dir)?.len(), 1);
    assert!(entries(&s.dir)?.is_empty());
    Ok(())
}
#[tokio::test]
async fn legacy_session_repository_and_unavailable_home() -> Result<()> {
    let mut p = Project::new()?;
    let own = p.session.dir.join("snapshots.git");
    project_git(
        &p.repo.root,
        &[
            "--git-dir",
            own.to_str().expect("UTF-8 git dir path"),
            "init",
            "-q",
        ],
    )
    .await?;
    p.repo = Snapshots::new(&p.session)?;
    assert_eq!(p.repo.git, resolved(&own)?);
    p.write("a", "a1");
    let turn = p.start().await?;
    p.write("a", "a2");
    turn.finish().await?;
    p.undo().await?;
    assert_eq!(p.read("a"), "a1");
    p.session.meta.cwd = std::env::home_dir().expect("resolve user home dir");
    assert!(Snapshots::new(&p.session).is_err());
    Ok(())
}
#[tokio::test]
async fn ignore_rules_large_literals_and_unborn_nested_repos() -> Result<()> {
    let p = Project::new()?;
    init(&p.path("docs")).await?;
    p.write("docs/notes", "draft");
    init(&p.path("lib")).await?;
    commit_file(&p.path("lib"), "original").await?;
    fs::create_dir(p.path("node_modules"))?;
    p.write("node_modules/file", "generated");
    p.write("data [1].bin", vec![0; (1 << 20) + 1]);
    p.write("code", "v1");
    let turn = p.start().await?;
    assert_eq!(
        p.repo
            .git(&["ls-tree", "-r", "--name-only", &turn.start])
            .await?,
        "code\nlib\n"
    );
    init(&p.path("fresh")).await?;
    p.write("fresh/draft", "preserve");
    p.write("docs/notes", "edited");
    p.write("data [1].bin", "small now");
    p.write("data 1.bin", "other");
    p.write("code", "v2");
    let diff = turn.finish().await?;
    assert_eq!(diff.actions.len(), 2, "{}", diff.text);
    p.undo().await?;
    assert_eq!(p.read("data [1].bin"), "small now");
    assert!(!p.path("data 1.bin").exists());
    assert_eq!(p.read("code"), "v1");
    assert_eq!(p.read("fresh/draft"), "preserve");
    let next = p.start().await?;
    assert_eq!(
        p.repo.git(&["show", "HEAD:data [1].bin"]).await?,
        "small now"
    );
    next.finish().await?;
    assert_eq!(p.read("docs/notes"), "edited");
    Ok(())
}
#[tokio::test]
async fn filesystem_case_rules_and_case_only_rename() -> Result<()> {
    let p = Project::new()?;
    p.write("Foo.txt", "keep me");
    assert_eq!(git::ignores_case(&p.repo.root), p.path("fOO.TXT").exists());
    assert!(!git::ignores_case(&p.path("missing")));
    let turn = p.start().await?;
    p.repo.git(&["config", "core.ignorecase", "false"]).await?;
    fs::rename(p.path("Foo.txt"), p.path("tmp"))?;
    fs::rename(p.path("tmp"), p.path("foo.txt"))?;
    turn.finish().await?;
    p.undo().await?;
    assert_eq!(p.read("Foo.txt"), "keep me");
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn windows_snapshot_recovers_abandoned_index_lock_but_preserves_live_writers() -> Result<()> {
    use std::{
        fs::FileTimes,
        time::{Duration, SystemTime},
    };
    let p = Project::new()?;
    p.write("a", "before");
    let guard = p.repo.lock().await?;
    let path = p.repo.git.join("index.lock");
    fs::write(&path, "")?;
    drop(guard);
    // A legacy client on Windows may not take freehand.lock. Neither a
    // freshly closed lock nor an open handle is proof of abandonment.
    drop(p.repo.lock().await?);
    assert!(path.exists());
    let writer = fs::File::options().write(true).open(&path)?;
    writer
        .set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(120)))?;
    drop(p.repo.lock().await?);
    assert!(path.exists());
    drop(writer);
    let turn = p.start().await?;
    assert!(!path.exists());
    turn.finish().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn stale_index_lock_only_cleared_under_exclusive_lock() -> Result<()> {
    let p = Project::new()?;
    p.write("a", "before");
    let lock = p.repo.lock().await?;
    let stale = p.repo.git.join("index.lock");
    fs::write(&stale, "")?;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), p.start())
            .await
            .is_err()
    );
    assert!(stale.exists());
    drop(lock);
    let t = p.start().await?;
    assert!(!stale.exists());
    p.write("a", "after");
    t.finish().await?;
    fs::write(&stale, "")?;
    assert!(p.repo.changes(false, "").await?.contains("+after"));
    fs::write(&stale, "")?;
    p.undo().await?;
    assert_eq!(p.read("a"), "before");
    Ok(())
}

#[tokio::test]
async fn checkpoint_recovers_from_timeout_or_transient_failure_but_stops_after_two_timeouts()
-> Result<()> {
    let p = Project::new()?;
    p.write("file", "initial");
    let turn = p.start().await?;
    turn.finish().await?;
    let timeout = || async {
        let mut repo = Snapshots::new(&p.session)?;
        repo.timeout = std::time::Duration::ZERO;
        let err = repo
            .checkpoint("slow")
            .await
            .err()
            .context("Expected timeout")?;
        ensure!(err.is::<tokio::time::error::Elapsed>(), "{err}");
        Ok::<_, anyhow::Error>(())
    };
    timeout().await?;
    p.start().await?.finish().await?;
    timeout().await?;
    let lock = p.repo.git.join("HEAD.lock");
    fs::write(&lock, "")?;
    assert!(p.start().await.is_err());
    fs::remove_file(lock)?;
    timeout().await?;
    timeout().await?;
    assert!(
        p.start()
            .await
            .err()
            .expect("snapshots disabled error")
            .to_string()
            .contains("off for this session")
    );
    assert_eq!(entries(&p.session.dir)?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn diff_reports_current_workspace_and_literal_paths_without_rewriting_history() -> Result<()>
{
    let p = Project::new()?;
    fs::create_dir(p.path("folder"))?;
    let a = p.start().await?;
    p.write("first", "1");
    a.finish().await?;
    let b = p.start().await?;
    p.write("folder/[1]", "2");
    let saved = b.finish().await?;
    p.write("folder/[1]", "3");
    p.write("folder/1", "other");
    assert!(saved.text.contains("+2\n"));
    let one = p.repo.changes(false, "folder/[1]").await?;
    assert!(one.contains("+3\n") && !one.contains("other"));
    assert!(p.repo.changes(true, "folder").await?.contains("other"));
    assert!(p.repo.changes(true, "").await?.contains("A first"));
    assert!(!p.repo.changes(false, "").await?.contains("A first"));
    assert_eq!(entries(&p.session.dir)?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn later_ignore_rules_retire_private_entries_without_deleting_files() -> Result<()> {
    let p = Project::new()?;
    init(&p.repo.root).await?;
    fs::create_dir(p.path(".idea"))?;
    let local = ".idea/workspace.xml";
    let shared = ".idea/project.xml";
    p.write(local, "initial view");
    p.write(shared, "staged configuration");
    project_git(&p.repo.root, &["add", "-f", shared]).await?;
    let index = fs::read(p.path(".git/index"))?;
    // Both files were captured before the project adopted its ignore rule.
    let old = p.start().await?;
    old.finish().await?;
    assert!(p.repo.git(&["ls-files"]).await?.contains(local));
    p.write(".gitignore", ".idea/\n");
    let t = p.start().await?;
    assert!(!p.repo.git(&["ls-files"]).await?.contains(local));
    assert_eq!(p.read(local), "initial view");
    let before = t.boundary().await?;
    p.write(local, "new window layout");
    p.write(shared, "new configuration");
    let command = t.command(&before, false).await?;
    let turn = t.finish().await?;
    for diff in [command, turn] {
        assert_eq!(diff.paths, [shared], "{}", diff.text);
        assert_eq!(diff.actions.len(), 1);
        assert!(!diff.text.contains(local));
    }
    let all = p.repo.changes(true, "").await?;
    assert!(!all.contains(local), "{all}");
    assert!(all.contains(shared));
    p.undo().await?;
    assert_eq!(p.read(local), "new window layout");
    assert_eq!(p.read(shared), "staged configuration");
    assert_eq!(fs::read(p.path(".git/index"))?, index);
    Ok(())
}

#[tokio::test]
async fn historical_blob_survives_project_prune() -> Result<()> {
    let p = Project::new()?;
    let root = &p.repo.root;
    init(root).await?;
    commit_file(root, "old body").await?;
    let id = project_git(root, &["rev-parse", "HEAD:tracked"]).await?;
    let turn = p.start().await?;
    p.write("tracked", "replacement");
    turn.finish().await?;
    project_git(root, &["add", "tracked"]).await?;
    project_git(root, &["commit", "--amend", "--no-edit"]).await?;
    project_git(root, &["reflog", "expire", "--expire=now", "--all"]).await?;
    project_git(root, &["gc", "--prune=now"]).await?;
    let oid = git2::Oid::from_str(id.trim())?;
    assert!(!git2::Repository::open(root)?.odb()?.exists(oid));
    assert!(git2::Repository::open_bare(&p.repo.git)?.odb()?.exists(oid));
    p.undo().await?;
    assert_eq!(p.read("tracked"), "old body");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn project_checkout_does_not_run_custom_hook_or_filter() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new()?;
    let root = &p.repo.root;
    init(root).await?;
    commit_file(root, "base").await?;
    p.write(".gitattributes", "tracked filter=localtest\n");
    project_git(
        root,
        &["config", "filter.localtest.smudge", "touch filter-ran; cat"],
    )
    .await?;
    p.write(".git/hooks/post-checkout", "#!/bin/sh\ntouch hook-ran\n");
    fs::set_permissions(
        root.join(".git/hooks/post-checkout"),
        fs::Permissions::from_mode(0o755),
    )?;
    fs::remove_file(root.join("tracked"))?;
    git::project_git(root, &["checkout", "HEAD", "--", "tracked"]).await?;
    assert_eq!(p.read("tracked"), "base");
    assert!(!root.join("hook-ran").exists());
    assert!(!root.join("filter-ran").exists());
    Ok(())
}

#[tokio::test]
async fn project_merge_disables_signing_and_custom_drivers() -> Result<()> {
    let p = Project::new()?;
    let root = &p.repo.root;
    init(root).await?;
    p.write(".gitattributes", "tracked merge=project\n");
    project_git(root, &["add", ".gitattributes"]).await?;
    commit_file(root, "base").await?;
    project_git(root, &["checkout", "-qb", "side"]).await?;
    commit_file(root, "side").await?;
    project_git(root, &["checkout", "-qb", "ours", "HEAD~1"]).await?;
    commit_file(root, "ours").await?;
    project_git(
        root,
        &["config", "merge.project.driver", "echo called > driver-ran"],
    )
    .await?;
    project_git(root, &["config", "commit.gpgsign", "true"]).await?;
    project_git(root, &["config", "gpg.program", "missing-program"]).await?;
    for (name, value) in [
        ("user.name", "fixture"),
        ("user.email", "fixture@example.invalid"),
    ] {
        project_git(root, &["config", name, value]).await?;
    }
    git::project_git(root, &["commit", "--allow-empty", "-qm", "unsigned"]).await?;
    assert!(
        git::project_git(root, &["merge", "--no-edit", "side"])
            .await
            .is_err()
    );
    assert!(!p.path("driver-ran").exists());
    Ok(())
}
