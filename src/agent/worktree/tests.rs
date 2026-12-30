use super::*;
use crate::{
    auth::{Auth, BASE, Settings},
    session::{self, Mode, Session, undo::project_git},
};
use std::{fs, path::PathBuf};

struct Repo {
    home: tempfile::TempDir,
    root: PathBuf,
}
async fn commit(dir: &Path) -> Result<()> {
    project_git(dir, &["add", "-A"]).await?;
    project_git(dir, &["commit", "-qm", "fixture"]).await?;
    Ok(())
}
impl Repo {
    async fn new() -> Result<Self> {
        let home = tempfile::tempdir()?;
        let root = resolved(home.path())?.join("test repo");
        fs::create_dir(&root)?;
        project_git(&root, &["init", "-q", "-b", "trunk"]).await?;
        for (k, v) in [
            ("user.name", "Tester"),
            ("user.email", "test@example.org"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
        ] {
            project_git(&root, &["config", k, v]).await?;
        }
        for file in ["a", "b", "gone"] {
            fs::write(root.join(file), "baseline")?;
        }
        fs::write(root.join(".gitignore"), ".env*\n")?;
        fs::write(root.join(".worktreeinclude"), ".env\n")?;
        commit(&root).await?;
        Ok(Self { home, root })
    }
    async fn agent(&self, dir: &Path) -> Result<Agent> {
        let settings = Settings::new(self.home.path().into(), BASE.into(), Auth::Api, None)?;
        let mut s = Session::open(
            self.home.path(),
            dir,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        s.meta.title = "worktree session".into();
        s.save().await?;
        let mut a = Agent::new(settings, s, String::new());
        a.join_workspace().await?;
        Ok(a)
    }
}
async fn edit(a: &Agent, files: &[(&str, &[u8])]) -> Result<()> {
    let t = Snapshots::new(&a.session)?
        .checkpoint_for("edit", true)
        .await?;
    let before = t.boundary().await?;
    for (path, data) in files {
        let p = a.session.meta.cwd.join(path);
        if data.is_empty() {
            fs::remove_file(&p)?
        } else {
            fs::write(&p, data)?;
        }
        #[cfg(unix)]
        if *path == "binary" {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(p, fs::Permissions::from_mode(0o755))?;
        }
    }
    t.verified(
        &before,
        true,
        Some(&files.iter().map(|(p, _)| p.to_string()).collect::<Vec<_>>()),
    )
    .await?;
    t.finish().await?;
    Ok(())
}
#[tokio::test]
async fn worktree_list_counts_nested_locks_but_only_exact_root_recents() -> Result<()> {
    let r = Repo::new().await?;
    let home = r.home.path();
    let other = worktree::add(home, &r.root, Some("other"), None).await?;
    let nested = r.root.join("sub");
    fs::create_dir(&nested)?;
    let open =
        |cwd: &Path| Session::open(home, cwd, Mode::Local, "model".into(), "low".into(), None);
    for cwd in [&r.root, &r.root, &r.root, &r.root, &nested, &other] {
        let mut saved = open(cwd)?;
        saved.meta.title = "saved".into();
        saved.save().await?;
    }
    let mut busy = open(&nested)?;
    busy.save().await?;
    let mut linked = open(&other)?;
    linked.meta.title = "active".into();
    linked.save().await?;
    let expected = |cwd: &Path| -> Result<String> {
        Ok(session::list(home, cwd)?
            .into_iter()
            .filter(|m| m.id != linked.meta.id)
            .take(3)
            .map(|m| m.id[..8].to_owned())
            .collect::<Vec<_>>()
            .join(" "))
    };
    let report = worktree::list(home, &other)?;
    for (branch, path, active) in [("trunk", &r.root, &busy), ("other", &other, &linked)] {
        let suffix = format!("1 active {} · recent {}", active.meta.id, expected(path)?);
        assert!(
            report
                .lines()
                .any(|line| line.starts_with(&format!("[{branch}]")) && line.ends_with(&suffix)),
            "{report}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn worktree_move_preserves_binary_modes_include_and_undo() -> Result<()> {
    let r = Repo::new().await?;
    let mut a = r.agent(&r.root).await?;
    fs::write(r.root.join(".env"), "copy")?;
    fs::write(r.root.join(".env.secret"), "keep")?;
    edit(&a, &[("a", b"change"), ("gone", b"")]).await?;
    edit(&a, &[("binary", b"\0\xff\x02")]).await?;
    let report = a
        .move_worktree(Some("feat/auth"), None, Policy::Auto, true)
        .await?;
    let wt = &a.session.meta.cwd;
    assert!(!worktree::dirty(&r.root)?, "{report}");
    assert_eq!(Layout::discover(wt)?.main, r.root);
    assert_eq!(Layout::discover(wt)?.badge().as_deref(), Some("feat/auth"));
    assert_eq!(workspace::trust(r.home.path(), wt)?, Some(true));
    assert_eq!(fs::read(wt.join(".env"))?, b"copy");
    assert!(!wt.join(".env.secret").exists());
    assert!(!wt.join("gone").exists());
    assert_eq!(fs::read(wt.join("binary"))?, b"\0\xff\x02");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(wt.join("binary"))?.permissions().mode() & 0o777,
            0o755
        );
    }
    assert_eq!(
        session::resolve(r.home.path(), &a.session.meta.id)?.cwd,
        *wt
    );
    let branches = Layout::discover(&r.root)?.branches()?;
    assert_eq!(
        session::browse_paths(r.home.path(), branches.keys().map(PathBuf::as_path))?.len(),
        1
    );
    assert!(session::browse(r.home.path(), Some(&r.root))?.is_empty());
    let db = Snapshots::new(&a.session)?;
    for n in [1, 2] {
        let plan = db.preview(None).await?;
        assert_eq!(plan.steps.len(), n);
        db.undo(&plan, false).await?;
    }
    assert!(!worktree::dirty(wt)?);
    Ok(())
}
#[tokio::test]
async fn worktree_peer_graduation_and_finish() -> Result<()> {
    let r = Repo::new().await?;
    let other = r.agent(&r.root).await?;
    let mut a = r.agent(&r.root).await?;
    edit(&other, &[("a", b"from peer")]).await?;
    edit(&a, &[("b", b"own")]).await?;
    let report = a
        .move_worktree(Some("feature"), None, Policy::Auto, true)
        .await?;
    let wt = a.session.meta.cwd.clone();
    assert_eq!(fs::read(wt.join("a"))?, b"baseline");
    assert_eq!(fs::read(wt.join("b"))?, b"own", "{report}");
    assert_eq!(fs::read(r.root.join("a"))?, b"from peer");
    assert_eq!(fs::read(r.root.join("b"))?, b"baseline", "{report}");
    assert!(a.finish_worktree(false).await.is_err());
    commit(&wt).await?;
    assert!(a.finish_worktree(false).await.is_err());
    commit(&r.root).await?;
    let intruder = r.agent(&wt).await?;
    assert!(a.finish_worktree(true).await.is_err());
    intruder
        .peer
        .context("peering required")?
        .depart(&r.root)
        .await?;
    drop(intruder.session);
    let report = a.finish_worktree(true).await?;
    assert_eq!(a.session.meta.cwd, r.root);
    assert!(!wt.exists(), "{report}");
    assert_eq!(fs::read(r.root.join("b"))?, b"own");
    assert!(
        git2::Repository::open(&r.root)?
            .find_branch("feature", git2::BranchType::Local)
            .is_err()
    );
    let sha = worktree::head(&r.root)?;
    let mut received = other.peer_view().context("peering required")?;
    received
        .wait_for(|v| {
            v.peers.iter().any(|p| {
                p.id == a.session.meta.id
                    && p.generation > 0
                    && p.edited == ["."]
                    && p.notes.iter().any(|msg| msg.contains(&sha))
            })
        })
        .await?;
    let db = Snapshots::new(&a.session)?;
    let plan = db.preview(None).await?;
    assert_eq!(plan.steps.len(), 1);
    db.undo(&plan, false).await?;
    assert_eq!(fs::read(r.root.join("a"))?, b"from peer");
    assert_eq!(fs::read(r.root.join("b"))?, b"baseline");
    let mut v = a.peer_view().context("peering required")?;
    v.wait_for(|v| v.peers.iter().any(|p| p.id == other.session.meta.id))
        .await?;
    Ok(())
}

#[tokio::test]
async fn worktree_departed_peer_and_external_edits_stay_in_main() -> Result<()> {
    let r = Repo::new().await?;
    let mut a = r.agent(&r.root).await?;
    let other = r.agent(&r.root).await?;
    edit(&other, &[("a", b"peer")]).await?;
    other.peer.context("missing peer")?.depart(&r.root).await?;
    drop(other.session);
    edit(&a, &[("b", b"mine"), ("shared", b"my draft")]).await?;
    fs::write(r.root.join("shared"), "external")?;
    let report = a
        .move_worktree(Some("mine"), None, Policy::MoveAll, false)
        .await?;
    let wt = &a.session.meta.cwd;
    assert!(report.contains("shared"), "{report}");
    assert_eq!(fs::read(r.root.join("shared"))?, b"external");
    assert!(!wt.join("shared").exists());
    assert_eq!(fs::read(wt.join("a"))?, b"baseline");
    assert_eq!(fs::read(r.root.join("a"))?, b"peer");
    assert_eq!(fs::read(wt.join("b"))?, b"mine");
    assert_eq!(fs::read(r.root.join("b"))?, b"baseline");
    Ok(())
}

#[tokio::test]
async fn worktree_wip_choice_staged_and_rollback() -> Result<()> {
    let r = Repo::new().await?;
    fs::write(r.root.join("a"), "staged")?;
    project_git(&r.root, &["add", "a"]).await?;
    fs::write(r.root.join("b"), "unsaved")?;
    let mut a = r.agent(&r.root).await?;
    let meta = fs::read(a.session.dir.join("session.json"))?;
    let err = a
        .move_worktree(Some("new"), None, Policy::Auto, true)
        .await
        .expect_err("choice required");
    assert!(err.to_string().contains("--move-all"), "{err:#}");
    fs::write(r.root.join(".worktreeinclude"), "../outside")?;
    let err = a
        .move_worktree(Some("new"), None, Policy::MoveAll, true)
        .await
        .expect_err("unsafe include");
    assert!(err.to_string().contains("Unsafe"), "{err:#}");
    assert_eq!(fs::read(a.session.dir.join("session.json"))?, meta);
    assert_eq!(Layout::discover(&r.root)?.branches()?.len(), 1);
    assert_eq!(fs::read(r.root.join("b"))?, b"unsaved");
    fs::write(r.root.join(".worktreeinclude"), ".env\n")?;
    let report = a
        .move_worktree(Some("new"), None, Policy::MoveAll, true)
        .await?;
    assert_eq!(fs::read(r.root.join("a"))?, b"staged", "{report}");
    assert_eq!(fs::read(r.root.join("b"))?, b"baseline", "{report}");
    assert_eq!(fs::read(a.session.meta.cwd.join("b"))?, b"unsaved");
    assert_eq!(fs::read(a.session.meta.cwd.join("a"))?, b"staged");
    Ok(())
}

#[tokio::test]
async fn worktree_merge_abort_and_locked_removal_after_return() -> Result<()> {
    let r = Repo::new().await?;
    let mut a = r.agent(&r.root).await?;
    a.move_worktree(Some("conflict"), None, Policy::Clean, false)
        .await?;
    let wt = a.session.meta.cwd.clone();
    fs::write(wt.join("a"), "theirs")?;
    commit(&wt).await?;
    fs::write(r.root.join("a"), "ours")?;
    commit(&r.root).await?;
    let before = worktree::head(&r.root)?;
    assert!(a.finish_worktree(false).await.is_err());
    assert_eq!(a.session.meta.cwd, wt);
    assert_eq!(worktree::head(&r.root)?, before);
    assert!(!worktree::dirty(&r.root)?);
    assert_eq!(fs::read(r.root.join("a"))?, b"ours");
    fs::write(wt.join("a"), "ours")?;
    commit(&wt).await?;
    project_git(&r.root, &["worktree", "lock", wt.to_str().context("path")?]).await?;
    let report = a.finish_worktree(true).await?;
    assert!(report.contains("/worktree rm conflict"), "{report}");
    assert!(wt.exists());
    assert_eq!(
        session::resolve(r.home.path(), &a.session.meta.id)?.cwd,
        r.root
    );
    project_git(
        &r.root,
        &["worktree", "unlock", wt.to_str().context("path")?],
    )
    .await?;
    worktree::manage(r.home.path(), &r.root, Some("conflict"), false, true, true).await?;
    assert!(!wt.exists());
    Ok(())
}

#[tokio::test]
async fn worktree_refuses_admission_during_removal_and_releases_partial_leases() -> Result<()> {
    let r = Repo::new().await?;
    let home = r.home.path();
    let wt = worktree::add(home, &r.root, Some("held"), None).await?;
    let lock = Leases::acquire(home, &[&wt]).await?;
    lock.exclusive(&wt, None).await?;
    assert!(r.agent(&wt).await.is_err());
    assert!(Leases::acquire(home, &[&wt, &r.root]).await.is_err());
    let other = Leases::acquire(home, &[&r.root]).await?;
    other.release(&[], "").await?;
    lock.release(&[], "").await?;
    let agent = r.agent(&wt).await?;
    assert!(
        worktree::manage(home, &r.root, Some("held"), false, true, false)
            .await
            .is_err()
    );
    agent.peer.context("peer")?.depart(&r.root).await?;
    drop(agent.session);
    fs::create_dir(wt.join("sub"))?;
    let nested = r.agent(&wt.join("sub")).await?;
    assert!(
        worktree::manage(home, &r.root, Some("held"), false, true, false)
            .await
            .is_err()
    );
    assert!(wt.exists());
    drop(nested);
    Ok(())
}

#[tokio::test]
async fn worktree_kept_edits_still_belong_to_departed_checkout() -> Result<()> {
    let r = Repo::new().await?;
    let mut first = r.agent(&r.root).await?;
    edit(&first, &[("a", b"owned in first")]).await?;
    first
        .move_worktree(Some("first"), None, Policy::Keep, false)
        .await?;
    let mut second = r.agent(&r.root).await?;
    edit(&second, &[("b", b"owned in second")]).await?;
    let report = second
        .move_worktree(Some("second"), None, Policy::MoveAll, false)
        .await?;
    assert_eq!(fs::read(r.root.join("a"))?, b"owned in first", "{report}");
    assert_eq!(fs::read(second.session.meta.cwd.join("a"))?, b"baseline");
    assert_eq!(
        fs::read(second.session.meta.cwd.join("b"))?,
        b"owned in second"
    );
    Ok(())
}

#[tokio::test]
async fn worktree_late_editor_blocks_cleanup_and_rollback() -> Result<()> {
    let r = Repo::new().await?;
    let mut a = r.agent(&r.root).await?;
    edit(&a, &[("a", b"before"), ("nested.txt", b"from agent")]).await?;
    let from = Snapshots::new(&a.session)?;
    let plan = from
        .transfer(worktree::head(&r.root)?, Policy::Auto, false)
        .await?;
    let layout = Layout::discover(&r.root)?;
    let (mut checkout, lease) = layout.create(r.home.path(), "race", None).await?;
    a.session.meta.cwd.clone_from(&checkout.root);
    let to = Snapshots::new(&a.session)?;
    plan.write(&from, &to, &mut checkout)?;
    fs::write(r.root.join("a"), "saved in main")?;
    assert!(plan.cleanup(&from, &to).await.is_err());
    assert_eq!(fs::read(r.root.join("a"))?, b"saved in main");
    assert_eq!(fs::read(r.root.join("nested.txt"))?, b"from agent");
    let wt = &checkout.root;
    fs::write(wt.join("a"), "saved in linked")?;
    let failed: Result<()> = Err(anyhow::anyhow!("simulated failed publication"));
    let err = checkout
        .resolve(r.home.path(), &r.root, &lease, failed)
        .await
        .expect_err("must fail");
    assert!(err.to_string().contains("kept"), "{err:#}");
    assert_eq!(fs::read(wt.join("a"))?, b"saved in linked");
    lease.release(&[], "").await?;
    Ok(())
}

#[tokio::test]
async fn worktree_failed_seed_reverts_only_new_files_and_branch() -> Result<()> {
    let r = Repo::new().await?;
    let mut a = r.agent(&r.root).await?;
    edit(&a, &[("a", b"mine"), ("gone", b""), ("untracked", b"new")]).await?;
    let meta = fs::read(a.session.dir.join("session.json"))?;
    let outputs = a.session.dir.join("outputs");
    fs::create_dir_all(&outputs)?;
    fs::write(outputs.join("diff-bad.patch"), "[broken\n")?;
    let e = a
        .move_worktree(Some("retry"), None, Policy::Auto, true)
        .await
        .expect_err("bad sidecar");
    assert_eq!(a.session.meta.cwd, r.root);
    assert_eq!(fs::read(a.session.dir.join("session.json"))?, meta);
    assert_eq!(Layout::discover(&r.root)?.branches()?.len(), 1, "{e:#}");
    assert_eq!(fs::read(r.root.join("a"))?, b"mine");
    assert!(!r.root.join("gone").exists());
    assert_eq!(fs::read(r.root.join("untracked"))?, b"new");
    fs::remove_file(outputs.join("diff-bad.patch"))?;
    a.move_worktree(Some("retry"), None, Policy::Auto, false)
        .await?;
    assert!(!worktree::dirty(&r.root)?);
    Ok(())
}

#[tokio::test]
async fn worktree_second_move_keeps_inline_undo_and_recovery() -> Result<()> {
    let r = Repo::new().await?;
    let mut a = r.agent(&r.root).await?;
    edit(&a, &[("b", b"new")]).await?;
    a.move_worktree(Some("first"), None, Policy::Auto, true)
        .await?;
    let first = a.session.meta.cwd.clone();
    let turn = Snapshots::new(&a.session)?
        .checkpoint_for("two files", true)
        .await?;
    let start = turn.boundary().await?;
    fs::write(first.join("a"), "second")?;
    let (inline, _) = turn.verified(&start, true, Some(&["a".into()])).await?;
    let actions = session::journal::record_diff(
        "diff",
        &a.session,
        "inline".into(),
        inline.text,
        inline.actions,
    )
    .await?;
    let start = turn.boundary().await?;
    fs::write(first.join("gone"), "third")?;
    turn.verified(&start, true, Some(&["gone".into()])).await?;
    turn.finish().await?;
    a.move_worktree(Some("second"), None, Policy::Auto, true)
        .await?;
    let wt = &a.session.meta.cwd;
    assert_eq!(wt.parent(), first.parent());
    assert!(!worktree::dirty(&first)?);
    actions
        .values()
        .next()
        .context("missing action")?
        .apply(&a.session)
        .await?;
    assert_eq!(fs::read(wt.join("a"))?, b"baseline");
    assert_eq!(fs::read(wt.join("gone"))?, b"third");
    fs::write(wt.join("gone"), "from editor")?;
    let db = Snapshots::new(&a.session)?;
    let plan = db.preview(None).await?;
    assert_eq!(plan.conflicts().collect::<Vec<_>>(), ["gone"]);
    let recovery = db.undo(&plan, true).await?.context("recovery")?;
    assert_eq!(fs::read(wt.join("gone"))?, b"baseline");
    recovery.put_back(&db).await?;
    assert_eq!(fs::read(wt.join("gone"))?, b"from editor");
    assert_eq!(fs::read(wt.join("b"))?, b"new");
    Ok(())
}

#[tokio::test]
async fn worktree_concurrent_finishes_and_main_edit_never_deadlock() -> Result<()> {
    let r = Repo::new().await?;
    let home = r.home.path();
    let main = &r.root;
    for branch in ["one", "two"] {
        let target = worktree::add(home, main, Some(branch), None).await?;
        fs::write(target.join(branch), branch)?;
        commit(&target).await?;
    }
    let mut editor = r.agent(main).await?;
    let guard = editor
        .peer
        .as_mut()
        .context("peer")?
        .restore(&["a".into()])
        .await?;
    let finish = |branch| worktree::manage(home, main, Some(branch), true, true, true);
    let before = worktree::head(main)?;
    let (one, two) = tokio::join!(finish("one"), finish("two"));
    assert!(one.is_err() && two.is_err());
    assert_eq!(worktree::head(main)?, before);
    guard.complete(None).await?;
    let (one, two) = tokio::join!(finish("one"), finish("two"));
    for (name, outcome) in [("one", one), ("two", two)] {
        if outcome.is_err() {
            finish(name).await?;
        }
        assert_eq!(fs::read_to_string(main.join(name))?, name);
    }
    assert_eq!(Layout::discover(main)?.branches()?.len(), 1);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn worktree_symlink_preserved_but_ignored_link_never_followed() -> Result<()> {
    use std::os::unix::fs::symlink;
    let r = Repo::new().await?;
    symlink("a", r.root.join(".env"))?;
    assert!(
        worktree::add(r.home.path(), &r.root, Some("links"), None)
            .await
            .is_err()
    );
    fs::remove_file(r.root.join(".env"))?;
    let mut a = r.agent(&r.root).await?;
    let turn = Snapshots::new(&a.session)?
        .checkpoint_for("link", true)
        .await?;
    let before = turn.boundary().await?;
    symlink("a", r.root.join("link"))?;
    turn.verified(&before, true, Some(&["link".into()])).await?;
    turn.finish().await?;
    let report = a
        .move_worktree(Some("links"), None, Policy::Auto, true)
        .await?;
    assert!(!r.root.join("link").exists(), "{report}");
    assert_eq!(
        fs::read_link(a.session.meta.cwd.join("link"))?,
        Path::new("a")
    );
    Ok(())
}

#[tokio::test]
async fn worktree_four_agents_split_edit_merge_and_reassemble() -> Result<()> {
    use futures_util::future::try_join_all;
    let r = Repo::new().await?;
    let mut team = Vec::new();
    // Each author starts in the same checkout and sees the earlier drafts.
    for i in 0..4 {
        let a = r.agent(&r.root).await?;
        let file = format!("adapter-{i}.txt");
        edit(&a, &[(&file, b"draft")]).await?;
        team.push((a, file));
    }
    for (a, file) in &mut team {
        let report = a.move_worktree(None, None, Policy::Auto, false).await?;
        let cwd = &a.session.meta.cwd;
        assert_eq!(fs::read(cwd.join(&*file))?, b"draft", "{report}");
        for i in 0..4 {
            let name = format!("adapter-{i}.txt");
            assert_eq!(cwd.join(&name).exists(), &name == file, "{report}");
        }
    }
    assert!(!worktree::dirty(&r.root)?);
    assert_eq!(Layout::discover(&r.root)?.branches()?.len(), 5);
    // Siblings have separate peer groups and indexes. A full-workspace claim
    // in one checkout must never stall any of the other three.
    try_join_all(team.iter_mut().map(|(a, file)| async move {
        let p = a.peer.as_mut().context("missing peer")?;
        let guard = p.restore(&[".".into()]).await?;
        edit(a, &[(file, file.as_bytes())]).await?;
        commit(&a.session.meta.cwd).await?;
        guard
            .complete(Some(crate::peer::paths::Paths::workspace()))
            .await
    }))
    .await?;
    for (a, _) in &mut team {
        a.finish_worktree(true).await?;
    }
    for (a, file) in &team {
        assert_eq!(fs::read_to_string(r.root.join(file))?, *file);
        let mut view = a.peer_view().context("no peer view")?;
        view.wait_for(|v| v.peers.len() == 3).await?;
    }
    assert_eq!(Layout::discover(&r.root)?.branches()?.len(), 1);
    assert!(!worktree::dirty(&r.root)?);
    Ok(())
}

#[tokio::test]
async fn verified_crash_does_not_pin_later_worktree_edits() -> Result<()> {
    let r = Repo::new().await?;
    let mut next = r.agent(&r.root).await?;
    edit(&next, &[("prior", b"before crash")]).await?;
    let first = r.agent(&r.root).await?;
    let snapshots = Snapshots::new(&first.session)?;
    let unfinished = snapshots.checkpoint_for("unfinished", true).await?;
    fs::write(r.root.join("b"), "interrupted")?;
    drop(unfinished);
    drop(first);
    edit(&next, &[("a", b"later")]).await?;
    next.move_worktree(Some("after-interrupt"), None, Policy::Auto, true)
        .await?;
    assert_eq!(fs::read(next.session.meta.cwd.join("a"))?, b"later");
    assert_eq!(fs::read(r.root.join("a"))?, b"baseline");
    assert_eq!(fs::read(r.root.join("b"))?, b"interrupted");
    assert_eq!(fs::read(r.root.join("prior"))?, b"before crash");
    Ok(())
}

#[tokio::test]
async fn worktree_cleanup_after_last_trash_keeps_unmerged_branch() -> Result<()> {
    let r = Repo::new().await?;
    let home = r.home.path();
    workspace::set_trust(home, &r.root, true)?;
    project_git(&r.root, &["branch", "main"]).await?;
    let wt = worktree::add(home, &r.root, Some("settingsui"), None).await?;
    project_git(&wt, &["branch", "-m", "feat/settings"]).await?;
    fs::write(wt.join("a"), "local commit")?;
    commit(&wt).await?;
    let tip = worktree::head(&wt)?;
    // The primary checkout may be on another branch that already has this commit.
    project_git(&r.root, &["merge", "--ff-only", &tip]).await?;
    let sub = wt.join("sub");
    fs::create_dir(&sub)?;
    let mut ids = vec![];
    for dir in [&wt, &sub] {
        let mut s = Session::open(home, dir, Mode::Local, "model".into(), "low".into(), None)?;
        s.save().await?;
        ids.push(s.meta.id.clone());
    }
    let folder = session::trash_with_folder(home, &ids[0])?;
    assert!(worktree::Cleanup::inspect(home, &folder)?.is_none());
    let folder = session::trash_with_folder(home, &ids[1])?;
    let preview = worktree::Cleanup::inspect(home, &folder)?.context("last session")?;
    assert!(preview.summary().contains("1 commit not in “main”"));
    assert!(wt.is_dir());
    preview.remove(home).await?;
    assert!(!wt.exists());
    assert_eq!(
        git2::Repository::open(&r.root)?
            .refname_to_id("refs/heads/feat/settings")?
            .to_string(),
        tip
    );
    assert_eq!(workspace::trust(home, &wt)?, None);
    assert_eq!(workspace::trust(home, &r.root)?, Some(true));
    Ok(())
}

#[tokio::test]
async fn worktree_cleanup_revalidates_before_removal() -> Result<()> {
    let r = Repo::new().await?;
    let home = r.home.path();
    assert!(worktree::Cleanup::inspect(home, &r.root)?.is_none());
    let external = home.join("external");
    project_git(
        &r.root,
        &[
            "worktree",
            "add",
            "-b",
            "external",
            external.to_str().context("path")?,
        ],
    )
    .await?;
    assert!(worktree::Cleanup::inspect(home, &external)?.is_none());
    let wt = worktree::add(home, &r.root, Some("cleanup"), None).await?;
    let inspect = || worktree::Cleanup::inspect(home, &wt)?.context("preview");
    let preview = inspect()?;
    assert!(preview.summary().contains("in “trunk”"));
    fs::write(wt.join("new"), "save me")?;
    assert!(!inspect()?.can_remove());
    assert!(preview.remove(home).await.is_err());
    fs::remove_file(wt.join("new"))?;
    let preview = inspect()?;
    fs::write(wt.join("b"), "later")?;
    commit(&wt).await?;
    assert!(preview.remove(home).await.is_err());
    let preview = inspect()?;
    let mut other = Session::open(home, &wt, Mode::Local, "model".into(), "low".into(), None)?;
    other.save().await?;
    drop(other);
    assert!(preview.remove(home).await.is_err());
    assert_eq!(fs::read_to_string(wt.join("b"))?, "later");
    Ok(())
}
