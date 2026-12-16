use super::*;

#[tokio::test]
async fn changing_files_after_confirmation_and_overlapping_sessions_stop_restore() -> Result<()> {
    let p = Project::new()?;
    p.write("a", "old");
    let turn = p.start().await?;
    p.write("a", "first");
    let diff = turn.finish().await?;
    let plan = p.repo.preview(None).await?;
    p.write("a", "external");
    assert!(p.repo.undo(&plan, true).await.is_err());
    assert!(diff.actions["M a"].apply(&p.session).await.is_err());
    assert_eq!(p.read("a"), "external");
    let turn = p.start().await?;
    let mut s = Session::open(
        p._tmp.path(),
        &p.repo.root,
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    s.save().await?;
    let peer = Snapshots::new(&s)?.checkpoint("other").await?;
    p.write("a", "overlap");
    peer.finish().await?;
    let diff = turn.finish().await?;
    let err = diff.actions["M a"]
        .apply(&p.session)
        .await
        .expect_err("overlapping session edit must fail");
    assert!(err.to_string().contains("overlapped"), "{err}");
    assert!(p.undo().await.is_err());
    assert_eq!(p.read("a"), "overlap");
    Ok(())
}

#[tokio::test]
async fn directory_replacing_file_aborts_before_writes() -> Result<()> {
    check_new_repository_parent("container").await
}

#[tokio::test]
async fn new_repository_above_deleted_file_aborts_before_writes() -> Result<()> {
    check_new_repository_parent("container/deep/old").await
}

async fn check_new_repository_parent(old: &str) -> Result<()> {
    let p = Project::new()?;
    let inner = p.path("container/deep");
    fs::create_dir_all(p.path(old).parent().expect("parent directory of old file"))?;
    p.write(old, "old");
    let one = p.start().await?;
    fs::remove_file(p.path(old))?;
    p.write("added", "keep this");
    init(&inner).await?;
    commit_file(&inner, "original").await?;
    if p.repo.ignore_case {
        fs::rename(inner.join(".git"), inner.join(".GIT"))?;
    }
    let diff = one.finish().await?;
    assert!(
        diff.actions[&format!("D {old}")]
            .apply(&p.session)
            .await
            .is_err()
    );
    assert!(p.undo().await.is_err());
    assert_eq!(p.read("added"), "keep this");
    assert_eq!(p.read("container/deep/tracked"), "original");
    Ok(())
}
#[cfg(unix)]
#[tokio::test]
async fn removing_links_never_touches_an_external_repository_or_follows_a_replaced_parent()
-> Result<()> {
    use std::os::unix::fs::symlink;
    let p = Project::new()?;
    let outside = p._tmp.path().join("outside");
    init(&outside).await?;
    commit_file(&outside, "external").await?;
    let one = p.start().await?;
    fs::create_dir(p.path("container"))?;
    symlink(&outside, p.path("link"))?;
    symlink(&outside, p.path("container/link"))?;
    one.finish().await?;
    p.undo().await?;
    assert!(!p.path("container").exists() && !p.path("link").is_symlink());
    fs::create_dir(p.path("dir"))?;
    p.write("dir/tracked", "before");
    let two = p.start().await?;
    p.write("dir/tracked", "external");
    let diff = two.finish().await?;
    fs::rename(p.path("dir"), p.path("moved"))?;
    symlink(&outside, p.path("dir"))?;
    assert!(
        diff.actions["M dir/tracked"]
            .apply(&p.session)
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(outside.join("tracked"))?, "external");
    Ok(())
}

#[tokio::test]
async fn write_during_restore_planning_stops_the_whole_plan() -> Result<()> {
    let p = Project::new()?;
    p.write("b", "old");
    let turn = p.start().await?;
    p.write("a", "added");
    p.write("b", "changed");
    turn.finish().await?;
    let plan = p.repo.preview(None).await?;
    let _lock = p.repo.lock().await?;
    p.write("b", "later save from another program");
    assert!(p.repo.apply(&plan, true).await.is_err());
    assert_eq!(p.read("a"), "added");
    assert_eq!(p.read("b"), "later save from another program");
    Ok(())
}
