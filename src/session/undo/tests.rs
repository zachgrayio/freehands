//! Behavioral counterparts of freehand/tests/test_snapshots.py and the
//! repository and lock regression suites. Exercise real Git, not a fake tree.
use super::*;
use crate::session::Mode;
mod commands;
struct Project {
    _tmp: tempfile::TempDir,
    session: Session,
    repo: Snapshots,
}
impl Project {
    fn new() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("work");
        fs::create_dir(&root)?;
        let session = Session::open(
            tmp.path(),
            &root,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let repo = Snapshots::new(&session)?;
        Ok(Self {
            _tmp: tmp,
            session,
            repo,
        })
    }
    fn path(&self, name: &str) -> PathBuf {
        self.repo.root.join(name)
    }
    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        fs::write(self.path(name), data).unwrap()
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name))
            .unwrap()
            .replace("\r\n", "\n")
    }
    async fn start(&self) -> Result<Turn> {
        self.repo.clone().checkpoint("test").await
    }
    async fn undo(&self) -> Result<()> {
        let plan = self.repo.preview(None).await?;
        self.repo.undo(&plan, false).await?;
        Ok(())
    }
}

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
    let recovery = p.repo.undo(&plan, true).await?.unwrap();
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

async fn project_git(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git::run(dir, None, args).await?)?)
}
async fn commit_file(dir: &Path, text: &str) -> Result<()> {
    fs::write(dir.join("tracked"), text)?;
    project_git(dir, &["add", "tracked"]).await?;
    project_git(dir, &["commit", "-qm", "fixture"]).await?;
    Ok(())
}
async fn init(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    project_git(dir, &["init", "-q"]).await?;
    Ok(())
}
#[tokio::test]
async fn shared_objects_leave_project_staged_and_dirty_files_alone() -> Result<()> {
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
    let alt = fs::read_to_string(p.repo.git.join("objects/info/alternates"))?;
    assert_eq!(resolved(Path::new(alt.trim_end()))?, p.path(".git/objects"));
    let blob = project_git(root, &["rev-parse", "HEAD:tracked"]).await?;
    assert!(
        !p.repo
            .git
            .join("objects")
            .join(&blob[..2])
            .join(blob[2..].trim())
            .exists()
    );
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
        &["--git-dir", own.to_str().unwrap(), "init", "-q"],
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
    p.session.meta.cwd = std::env::home_dir().unwrap();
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
    let err = diff.actions["M a"].apply(&p.session).await.unwrap_err();
    assert!(err.to_string().contains("overlapped"), "{err}");
    assert!(p.undo().await.is_err());
    assert_eq!(p.read("a"), "overlap");
    Ok(())
}

// Each case owns a fresh workspace so the runner can schedule real Git
// worktrees, submodules and ordinary repositories independently.
mod nested_repositories {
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
                storage.to_str().unwrap(),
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
                inner.to_str().unwrap(),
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
                storage.to_str().unwrap(),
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
            let err = p.undo().await.unwrap_err();
            assert!(err.to_string().contains("nested Git repository"), "{err}");
            assert_eq!(p.read("a"), "after");
            assert_eq!(p.read("added"), "keep");
            assert!(p.repo.preview(Some(&one.start)).await.is_err());
            assert!(
                diff.actions
                    .values()
                    .find(|r| r.path == "inner")
                    .unwrap()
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
    fs::create_dir_all(p.path(old).parent().unwrap())?;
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
            .unwrap()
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
    let remaining = rejected.remaining.unwrap();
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
    let remaining = event.remaining.unwrap();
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
