use super::*;

async fn outer() -> Result<Project> {
    let p = Project::new()?;
    init(&p.repo.root).await?;
    Ok(p)
}

async fn ordinary() -> Result<Project> {
    let p = outer().await?;
    let inner = p.path("inner");
    init(&inner).await?;
    commit_file(&inner, "original").await?;
    Ok(p)
}

async fn storage(p: &Project) -> Result<PathBuf> {
    let dir = p._tmp.path().join("storage");
    init(&dir).await?;
    commit_file(&dir, "original").await?;
    Ok(dir)
}

#[tokio::test]
async fn added_after_checkpoint() -> Result<()> {
    let p = Project::new()?;
    p.write("a", "before");
    let one = p.start().await?;
    let inner = p.path("inner");
    init(&inner).await?;
    commit_file(&inner, "local commit").await?;
    check_undo(&p, one, true).await
}

#[tokio::test]
async fn advanced_head() -> Result<()> {
    advance(ordinary().await?).await
}

#[tokio::test]
async fn unchanged_head_allows_undo() -> Result<()> {
    let p = ordinary().await?;
    p.write("a", "before");
    let one = p.start().await?;
    check_undo(&p, one, false).await
}

#[tokio::test]
async fn separate_git_dir() -> Result<()> {
    let p = outer().await?;
    let inner = p.path("inner");
    let storage = p._tmp.path().join("storage");
    fs::create_dir(&inner)?;
    project_git(
        &inner,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            storage.to_str().expect("UTF-8 storage path"),
        ],
    )
    .await?;
    commit_file(&inner, "original").await?;
    advance(p).await
}

#[tokio::test]
async fn linked_worktree() -> Result<()> {
    let p = outer().await?;
    let storage = storage(&p).await?;
    let inner = p.path("inner");
    project_git(
        &storage,
        &[
            "worktree",
            "add",
            "-qb",
            "inner-work",
            inner.to_str().expect("UTF-8 inner path"),
        ],
    )
    .await?;
    advance(p).await
}

#[tokio::test]
async fn submodule() -> Result<()> {
    let p = outer().await?;
    let storage = storage(&p).await?;
    project_git(
        &p.repo.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            storage.to_str().expect("UTF-8 storage path"),
            "inner",
        ],
    )
    .await?;
    advance(p).await
}

async fn advance(p: Project) -> Result<()> {
    p.write("a", "before");
    let one = p.start().await?;
    commit_file(&p.path("inner"), "local commit").await?;
    check_undo(&p, one, true).await
}

// Changing the nested HEAD must block the whole plan, but not a
// selective undo of an unrelated file. Dirt alone must not block it.
async fn check_undo(p: &Project, one: Turn, changed: bool) -> Result<()> {
    let inner = p.path("inner");
    p.write("inner/tracked", "uncommitted");
    p.write("inner/draft", "untracked");
    p.write("a", "after");
    p.write("added", "keep");
    let diff = one.finish().await?;
    let head = project_git(&inner, &["rev-parse", "HEAD"]).await?;
    if !changed {
        p.undo().await?;
    } else {
        let err = p
            .undo()
            .await
            .expect_err("undo must fail when nested HEAD changed");
        assert!(err.to_string().contains("nested Git repository"), "{err}");
        assert_eq!(p.read("a"), "after");
        assert_eq!(p.read("added"), "keep");
        assert!(p.repo.preview(Some(&one.start)).await.is_err());
        assert!(
            diff.actions
                .values()
                .find(|r| r.path == "inner")
                .expect("inner repo action")
                .apply(&p.session)
                .await
                .is_err()
        );
        diff.actions["M a"].apply(&p.session).await?;
        assert_eq!(entries(&p.session.dir)?.len(), 1);
    }
    assert_eq!(p.read("a"), "before");
    assert_eq!(p.read("inner/tracked"), "uncommitted");
    assert_eq!(p.read("inner/draft"), "untracked");
    assert_eq!(project_git(&inner, &["rev-parse", "HEAD"]).await?, head);
    Ok(())
}
