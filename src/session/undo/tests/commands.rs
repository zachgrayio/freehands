use super::*;

#[tokio::test]
async fn commands_match_git_and_preserve_project_index() -> Result<()> {
    let p = Project::new()?;
    init(&p.repo.root).await?;
    commit_file(&p.repo.root, "project").await?;
    p.write("edit", "before\n");
    p.write("remove", "file");
    p.write(".gitignore", "*.out\n");
    let index = fs::read(p.path(".git/index"))?;
    let t = p.start().await?;
    let first = t.boundary().await?;
    assert_ne!(first, t.start);
    assert!(t.command(&first, false).await?.text.is_empty());
    assert_eq!(p.repo.git(&["rev-parse", "HEAD"]).await?.trim(), first);
    p.write("edit", "editor\n");
    let before = t.boundary().await?;
    assert_eq!(
        p.repo.git(&["show", &format!("{before}:edit")]).await?,
        "editor\n"
    );
    fs::create_dir(p.path("sub"))?;
    p.write("sub/说明 [1].bin", b"a\0b");
    p.write("edit", "newest\n");
    p.write("skip.out", "ignored");
    fs::remove_file(p.path("remove"))?;
    let patch = t.command(&before, false).await?;
    assert_eq!(patch.actions.len(), 3, "{}", patch.text);
    let actual = p.repo.git(&["rev-parse", "HEAD^{tree}"]).await?;
    p.repo.stage().await?;
    assert_eq!(
        actual,
        p.repo.git(&["write-tree"]).await?,
        "tree must match command-line Git"
    );
    let before = t.boundary().await?;
    p.write("edit", "saved!\n");
    let preview = t.command(&before, true).await?;
    assert!(!preview.text.is_empty());
    assert_eq!(preview.text, t.command(&before, false).await?.text);
    let before = t.boundary().await?;
    p.write("edit", "edited\n");
    assert!(t.command(&before, false).await?.text.contains("+edited"));
    t.finish().await?;
    p.repo.git(&["fsck", "--no-dangling"]).await?;
    p.undo().await?;
    assert_eq!(p.read("edit"), "before\n");
    assert_eq!(p.read("remove"), "file");
    assert_eq!(index, fs::read(p.path(".git/index"))?);
    Ok(())
}

#[tokio::test]
#[ignore = "release microbenchmark; includes private lock and real diffs"]
async fn command_checkpoint_speed() -> Result<()> {
    use std::time::Instant;
    for n in [202, 3002] {
        let p = Project::new()?;
        let content = format!("{}\n", "x".repeat(2048));
        for i in 0..n {
            p.write(&format!("file{i}"), &content);
        }
        let t = p.start().await?;
        for edit in [false, true] {
            let mut times = Vec::new();
            for i in 0..16 {
                let s = Instant::now();
                let before = t.boundary().await?;
                let pre = s.elapsed();
                if edit {
                    p.write("file1", format!("edit {i:02}\n"));
                }
                let s = Instant::now();
                let diff = t.command(&before, false).await?;
                let cost = pre + s.elapsed();
                assert_eq!(diff.actions.len(), usize::from(edit));
                if i > 0 {
                    times.push(cost);
                }
            }
            times.sort();
            println!(
                "files={n} edit={edit} median={:?} max={:?}",
                times[7], times[14]
            );
        }
        t.finish().await?;
    }
    Ok(())
}

#[tokio::test]
async fn ordinary_commands_do_not_need_git_processes_until_patch_display() -> Result<()> {
    let p = Project::new()?;
    p.write("file", "initial\n");
    let mut t = p.start().await?;
    // Every private CLI invocation fails deterministically at this timeout.
    t.repo.timeout = std::time::Duration::ZERO;
    let first = t.boundary().await?;
    assert_ne!(t.start, first);
    assert!(t.command(&first, true).await?.text.is_empty());
    assert!(t.command(&first, false).await?.text.is_empty());
    p.write("file", "outside edit\n");
    let second = t.boundary().await?;
    p.write("file", "command edit\n");
    // Skip patch display here to isolate the two embedded writes.
    let id = t.repo.command_tree(Boundary::After(second)).await?.1;
    assert_eq!(
        p.repo.git(&["show", &format!("{id}:file")]).await?,
        "command edit\n"
    );
    assert_eq!(
        p.repo.git(&["show", &format!("{id}^:file")]).await?,
        "outside edit\n"
    );
    Ok(())
}

#[tokio::test]
async fn preview_reverted_before_exit_does_not_publish_stale_data() -> Result<()> {
    let p = Project::new()?;
    p.write("file", "original");
    let t = p.start().await?;
    let before = t.boundary().await?;
    p.write("file", "replaced");
    assert!(t.command(&before, true).await?.text.contains("+replaced"));
    p.write("file", "original");
    assert!(t.command(&before, false).await?.text.is_empty());
    assert_eq!(p.repo.git(&["rev-parse", "HEAD"]).await?.trim(), before);
    let other = t.boundary().await?;
    assert!(t.command(&before, false).await?.text.is_empty());
    assert_eq!(p.repo.git(&["rev-parse", "HEAD^"]).await?.trim(), other);
    Ok(())
}

#[tokio::test]
async fn new_nested_repo_never_stages_its_files_in_the_outer_tree() -> Result<()> {
    let p = Project::new()?;
    let t = p.start().await?;
    let before = t.boundary().await?;
    init(&p.path("nested")).await?;
    p.write("nested/draft", "private");
    p.write("normal", "hello");
    t.command(&before, false).await?;
    assert_eq!(
        p.repo
            .git(&["ls-tree", "--name-only", "-r", "HEAD"])
            .await?,
        "normal\n"
    );
    let before = t.boundary().await?;
    commit_file(&p.path("nested"), "v1").await?;
    t.command(&before, false).await?;
    let nested = p.repo.git(&["ls-tree", "HEAD", "nested"]).await?;
    assert!(nested.starts_with("160000 commit"), "{nested}");
    Ok(())
}

#[tokio::test]
async fn oversize_fallback_keeps_literal_exclusions_and_attributes() -> Result<()> {
    let p = Project::new()?;
    let t = p.start().await?;
    let first = t.boundary().await?;
    p.write("data[1]", vec![0; (1 << 20) + 1]);
    p.write("data1", "small");
    let patch = t.command(&first, false).await?;
    assert_eq!(patch.actions.len(), 1);
    let second = t.boundary().await?;
    p.write("data[1]", "now small");
    p.write(".gitattributes", "*.txt text eol=lf\n");
    p.write("lines.txt", "normal\r\n");
    t.command(&second, false).await?;
    assert_eq!(p.repo.git(&["show", "HEAD:lines.txt"]).await?, "normal\n");
    assert_eq!(
        p.repo.git(&["ls-tree", "--name-only", "HEAD"]).await?,
        ".gitattributes\ndata1\nlines.txt\n"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn executable_bit_and_link_target_are_recorded_without_following_link() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let p = Project::new()?;
    p.write("script", "echo ok\n");
    fs::set_permissions(p.path("script"), fs::Permissions::from_mode(0o644))?;
    let t = p.start().await?;
    let before = t.boundary().await?;
    fs::set_permissions(p.path("script"), fs::Permissions::from_mode(0o755))?;
    t.command(&before, false).await?;
    assert!(
        p.repo
            .git(&["ls-tree", "HEAD", "script"])
            .await?
            .starts_with("100755 blob")
    );
    let before = t.boundary().await?;
    symlink("../outside", p.path("link"))?;
    t.command(&before, false).await?;
    assert_eq!(p.repo.git(&["show", "HEAD:link"]).await?, "../outside");
    Ok(())
}
