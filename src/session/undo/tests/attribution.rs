//! Test actual object/mode transitions and durable attribution on reopen.
use super::*;

impl Project {
    pub(super) async fn peer(&self) -> Result<Session> {
        let mut peer = Session::open(
            self._tmp.path(),
            &self.repo.root,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        peer.save().await?;
        Ok(peer)
    }
    fn writes(&self, edits: &[(&str, &[u8])]) -> freehands_code_mode::WriteLog {
        let mut log = freehands_code_mode::WriteLog::default();
        for (name, data) in edits {
            log.paths
                .push(self.path(name).to_string_lossy().into_owned());
            log.fingerprints
                .push(freehands_code_mode::WriteLog::fingerprint(data));
        }
        log
    }
    async fn coordinated(&self) -> Result<Turn> {
        self.repo.clone().checkpoint_for("edit", true).await
    }
}

#[tokio::test]
async fn interrupted_publication_does_not_grant_ownership() -> Result<()> {
    let p = Project::new()?;
    let other = p.peer().await?;
    let t = p.coordinated().await?;
    let before = t.boundary().await?;
    let unfinished = Snapshots::new(&other)?
        .checkpoint_for("interrupted", true)
        .await?;
    unfinished.boundary().await?;
    p.write("same", "identical");
    drop(unfinished); // peer exits without publishing an interval or end
    drop(other);
    let (inline, _) = t.verified(&before, true, Some(&["same".into()])).await?;
    let diff = t.finish().await?;
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(p.session.dir.join("snapshots.json"))?)?;
    assert_eq!(saved[0]["evidence"]["ownership"]["same"], "Unknown");
    assert!(diff.actions.is_empty() && inline.actions.is_empty());
    let repo = Snapshots::new(&p.session)?;
    assert!(repo.preview(None).await?.steps.is_empty());
    assert!(repo.changes(false, "").await?.contains("+identical"));
    assert_eq!(p.read("same"), "identical");
    Ok(())
}

#[tokio::test]
async fn corrupt_closed_sibling_does_not_poison_new_checkpoints() -> Result<()> {
    let p = Project::new()?;
    let other = p.peer().await?;
    fs::write(other.dir.join("snapshots.json"), "[")?;
    drop(other);
    let turn = p.coordinated().await?;
    let before = turn.boundary().await?;
    p.write("new", "mine");
    turn.verified(&before, true, Some(&["new".into()])).await?;
    assert!(turn.finish().await?.actions.contains_key("A new"));
    Ok(())
}

#[tokio::test]
async fn corrupt_live_and_departed_histories_keep_diffs_readable() -> Result<()> {
    let p = Project::new()?;
    let other = p.peer().await?;
    let turn = p.coordinated().await?;
    let before = turn.boundary().await?;
    p.write("mine", "local\n");
    turn.verified(&before, true, Some(&["mine".into()])).await?;
    let saved = turn.finish().await?;
    let departed = p
        .repo
        .git
        .join("departures")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&departed)?;
    for dir in [&other.dir, &departed] {
        fs::write(dir.join("snapshots.json"), "[")?;
        assert!(p.repo.changes(false, "").await?.contains("+local"));
        assert!(saved.actions["A mine"].apply(&p.session).await.is_err());
        fs::remove_file(dir.join("snapshots.json"))?;
    }
    fs::write(departed.join("snapshots.json"), "[")?;
    let turn = p.coordinated().await?;
    let before = turn.boundary().await?;
    p.write("later", "safe");
    turn.verified(&before, true, Some(&["later".into()]))
        .await?;
    let diff = turn.finish().await?;
    diff.actions["A later"].apply(&p.session).await?;
    assert_eq!(p.read("mine"), "local\n");
    Ok(())
}

#[tokio::test]
async fn verified_crash_does_not_poison_new_checkpoints() -> Result<()> {
    let p = Project::new()?;
    let other = p.peer().await?;
    let id = uuid::Uuid::parse_str(&other.meta.id)?;
    let open = Snapshots::new(&other)?
        .checkpoint_for("crashed", true)
        .await?;
    p.write("before", "preserved");
    drop(open);
    drop(other);
    Snapshots::reverify(p._tmp.path(), &p.repo.root, id).await?;
    let turn = p.coordinated().await?;
    let before = turn.boundary().await?;
    p.write("after", "mine");
    turn.verified(&before, true, Some(&["after".into()]))
        .await?;
    let diff = turn.finish().await?;
    assert!(diff.actions.contains_key("A after"));
    p.repo.undo(&p.repo.preview(None).await?, false).await?;
    assert_eq!(p.read("before"), "preserved");
    Ok(())
}

#[tokio::test]
async fn subsequent_unfinished_peer_blocks_existing_actions() -> Result<()> {
    let p = Project::new()?;
    let t = p.coordinated().await?;
    let before = t.boundary().await?;
    p.write("same", "identical");
    t.verified(&before, true, Some(&["same".into()])).await?;
    let diff = t.finish().await?;
    let plan = p.repo.preview(None).await?;
    let other = p.peer().await?;
    let unfinished = Snapshots::new(&other)?
        .checkpoint_for("unfinished", true)
        .await?;
    unfinished.boundary().await?;
    p.write("same", "identical");
    drop(unfinished);
    let repo = Snapshots::new(&p.session)?;
    assert!(repo.undo(&plan, true).await.is_err());
    assert!(diff.actions["A same"].apply(&p.session).await.is_err());
    assert_eq!(p.read("same"), "identical");
    Ok(())
}

#[tokio::test]
async fn identical_blobs_and_deletes_keep_distinct_owners() -> Result<()> {
    let p = Project::new()?;
    p.write("mine", "identical");
    p.write("theirs", "identical");
    let other = p.peer().await?;
    let a = p.coordinated().await?;
    let b = Snapshots::new(&other)?
        .checkpoint_for("peer delete", true)
        .await?;
    let from = a.boundary().await?;
    let peer_from = b.boundary().await?;
    fs::remove_file(p.path("theirs"))?;
    b.verified(&peer_from, true, Some(&["theirs".into()]))
        .await?;
    b.finish().await?;
    drop(other);
    fs::remove_file(p.path("mine"))?;
    a.verified(&from, true, Some(&["mine".into()])).await?;
    let diff = a.finish().await?;
    assert!(diff.text.contains(" edited theirs"), "{}", diff.text);
    assert_eq!(diff.actions.len(), 1);
    diff.actions["D mine"].apply(&p.session).await?;
    assert_eq!(p.read("mine"), "identical");
    assert!(!p.path("theirs").exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn executable_bit_only_is_a_real_transition() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new()?;
    p.write("script", "echo ok\n");
    let file = p.path("script");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    let t = p.coordinated().await?;
    let from = t.boundary().await?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
    t.verified(&from, true, Some(&["script".into()])).await?;
    let diff = t.finish().await?;
    assert!(diff.actions.contains_key("M script"), "{}", diff.text);
    p.undo().await?;
    assert_eq!(file.metadata()?.permissions().mode() & 0o111, 0);
    Ok(())
}

#[tokio::test]
async fn missing_command_boundary_does_not_imply_local_ownership() -> Result<()> {
    let p = Project::new()?;
    let t = p.coordinated().await?;
    let from = t.boundary().await?;
    p.write("file", "new");
    t.verified(&from, true, Some(&["file".into()])).await?;
    // A lost reference must not turn the remaining final blob into proof.
    let index = p.session.dir.join("snapshots.json");
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&index)?)?;
    saved[0]["evidence"]["intervals"][0]["before"] = "0".repeat(40).into();
    fs::write(index, serde_json::to_vec(&saved)?)?;
    let diff = t.finish().await?;
    assert_eq!(diff.text.trim(), "Unknown: file");
    assert!(diff.actions.is_empty());
    assert!(p.repo.preview(None).await?.steps.is_empty());
    Ok(())
}

#[tokio::test]
async fn peer_changes_during_a_wait_never_become_local_additions() -> Result<()> {
    let p = Project::new()?;
    p.write("README.md", "start\n");
    let other = p.peer().await?;
    let peer = Snapshots::new(&other)?
        .checkpoint_for("append bar", true)
        .await?;
    let peer_start = peer.boundary().await?;
    let notice = format!("Peer {} edited README.md", &other.meta.id[..8]);
    p.write("README.md", "start\nbar\n");
    // The rejected write never started. The next command only reads while
    // the peer is still writing, then ends before the peer publishes.
    let t = p.coordinated().await?;
    let wait = t.boundary().await?;
    p.write("README.md", "start\nbar\nbar\n");
    let (inline, change) = t.verified(&wait, true, Some(&[])).await?;
    assert_eq!(change.observed, ["README.md"]);
    assert!(change.edited.is_empty());
    assert!(inline.text.is_empty(), "{}", inline.text);
    assert!(inline.actions.is_empty());
    p.write("README.md", "start\nbar\nbar\nbar\n");
    let path = ["README.md".to_owned()];
    peer.verified(&peer_start, true, Some(&path)).await?;
    peer.finish().await?;
    drop(other);
    // Our fresh retry succeeds on top of the peer's version.
    let local = t.boundary().await?;
    p.write("README.md", "start\nbar\nbar\nbar\nfoo\n");
    let (retry, _) = t.verified(&local, true, Some(&path)).await?;
    let total = t.finish().await?;
    assert!(retry.actions.is_empty() && total.actions.is_empty());
    assert!(total.text.contains(&notice), "{}", total.text);
    let reopened = Snapshots::new(&p.session)?;
    for text in [
        retry.text.as_str(),
        total.text.as_str(),
        &reopened.changes(false, "README.md").await?,
        &reopened.changes(true, "").await?,
    ] {
        assert!(
            text.contains("Shared: README.md") && text.contains("+foo") && text.contains("+1 -0"),
            "{text}"
        );
        assert!(!text.contains("+bar"), "{text}");
    }
    assert!(reopened.preview(None).await?.steps.is_empty());
    Ok(())
}

#[tokio::test]
async fn conflict_only_turn_does_not_render_an_unfinished_peers_patch() -> Result<()> {
    let p = Project::new()?;
    let other = p.peer().await?;
    let peer = Snapshots::new(&other)?
        .checkpoint_for("append bar", true)
        .await?;
    let from = peer.boundary().await?;
    let t = p.coordinated().await?;
    p.write("README.md", "bar\n");
    let diff = t.finish().await?;
    assert!(!diff.text.contains("+bar"), "{}", diff.text);
    assert!(diff.actions.is_empty());
    peer.verified(&from, true, Some(&["README.md".into()]))
        .await?;
    peer.finish().await?;
    let text = p.repo.changes(false, "").await?;
    assert!(
        text.contains(" edited README.md") && !text.contains("+bar"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn unfinished_reader_does_not_relabel_a_verified_writer() -> Result<()> {
    let mut p = Project::new()?;
    p.write("README.md", "base\n");
    let reader = p.peer().await?;
    p.session.save().await?;
    let t = p.coordinated().await?;
    let baseline = t.boundary().await?;
    let wait = Snapshots::new(&reader)?
        .checkpoint_for("wait", true)
        .await?;
    let before = wait.boundary().await?;
    p.write("README.md", "base\nfoo\n");
    let (inline, _) = t
        .verified(&baseline, true, Some(&["README.md".into()]))
        .await?;
    let (observed, _) = wait.verified(&before, true, Some(&[])).await?;
    let finished = t.finish().await?;
    for patch in [inline, finished] {
        assert!(
            patch.text.contains("+foo") && !patch.text.contains("Unknown:"),
            "{}",
            patch.text
        );
        assert!(patch.actions.is_empty());
    }
    assert!(p.repo.preview(None).await?.steps.is_empty());
    let notice = format!("Peer {} edited README.md", &p.session.meta.id[..8]);
    for patch in [observed, wait.finish().await?] {
        assert_eq!(patch.text.trim(), notice);
        assert!(patch.actions.is_empty());
    }
    Ok(())
}

fn idle_peer(peer: &Session) -> crate::peer::PeerView {
    crate::peer::PeerView {
        peers: vec![crate::peer::Peer {
            id: peer.meta.id.clone(),
            phase: "idle".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn peer_turns_group_commands_and_recover_coalesced_prompts() -> Result<()> {
    let p = Project::new()?;
    let peer = p.peer().await?;
    let repo = Snapshots::new(&peer)?;
    let old = repo.clone().checkpoint_for("old", true).await?;
    let before = old.boundary().await?;
    p.write("old", "history");
    old.verified(&before, true, Some(&["old".into()])).await?;
    old.finish().await?;
    let (tx, view) = tokio::sync::watch::channel(Default::default());
    let mut turns = PeerTurns::subscribe(p.repo.clone(), view);
    let first = repo.clone().checkpoint_for("private text", true).await?;
    for (name, text) in [
        ("foo.md", "one\n"),
        ("other", "two\n"),
        ("foo.md", "three\n"),
    ] {
        let before = first.boundary().await?;
        p.write(name, text);
        first.verified(&before, true, Some(&[name.into()])).await?;
    }
    p.write("unrelated", "external");
    first.finish().await?;
    let second = repo.checkpoint_for("next", true).await?;
    let before = second.boundary().await?;
    p.write("foo.md", "four\n");
    second
        .verified(&before, true, Some(&["foo.md".into()]))
        .await?;
    second.finish().await?;
    p.write("foo.md", "uncommitted today");
    tx.send_replace(idle_peer(&peer));
    let deadline = std::time::Duration::from_secs(10);
    let (title, patch) = tokio::time::timeout(deadline, turns.next()).await?;
    assert_eq!(title, format!("Peer {} · Turn changes", &peer.meta.id[..8]));
    assert!(
        patch.contains("+three") && patch.contains("+two"),
        "{patch}"
    );
    assert_eq!(patch.matches("A foo.md").count(), 1);
    for unexpected in [
        "+one",
        "unrelated",
        "external",
        "private text",
        "history",
        "four",
    ] {
        assert!(!patch.contains(unexpected), "{patch}");
    }
    let (_, patch) = tokio::time::timeout(deadline, turns.next()).await?;
    assert!(
        patch.contains("-three") && patch.contains("+four"),
        "{patch}"
    );
    assert!(!patch.contains("uncommitted"));
    tx.send_replace(idle_peer(&peer));
    drop(tx);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), turns.next())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn peer_turns_wait_for_publication_and_skip_already_displayed_command() -> Result<()> {
    let p = Project::new()?;
    let peer = p.peer().await?;
    let (tx, view) = tokio::sync::watch::channel(Default::default());
    let mut turns = PeerTurns::subscribe(p.repo.clone(), view);
    let local = p.coordinated().await?;
    let third = p.peer().await?;
    let _thinking = Snapshots::new(&third)?
        .checkpoint_for("thinking", true)
        .await?;
    let remote = Snapshots::new(&peer)?
        .checkpoint_for("private", true)
        .await?;
    let before = remote.boundary().await?;
    p.write("seen", "posted while busy");
    remote
        .verified(&before, true, Some(&["seen".into()]))
        .await?;
    let diff = local.finish().await?;
    assert!(diff.text.contains(" edited seen"), "{}", diff.text);
    turns.displayed(&diff);
    let before = remote.boundary().await?;
    p.write("late", "posted while idle");
    remote
        .verified(&before, true, Some(&["late".into()]))
        .await?;
    // ACP publishes idle before finish. No second watch event follows it.
    tx.send_replace(idle_peer(&peer));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), turns.next())
            .await
            .is_err()
    );
    assert!(
        remote.finish().await?.actions.is_empty(),
        "An overlapping third session must still block Undo"
    );
    let (_, patch) = tokio::time::timeout(std::time::Duration::from_secs(10), turns.next()).await?;
    assert!(
        patch.contains("A late") && !patch.contains("seen"),
        "{patch}"
    );
    Ok(())
}

#[tokio::test]
async fn ignored_targets_show_local_metadata_and_path_only_peer_views() -> Result<()> {
    let p = Project::new()?;
    p.write(".gitignore", "/target/\n.idea/\n");
    fs::create_dir(p.path(".idea"))?;
    let peer = p.peer().await?;
    let (tx, view) = tokio::sync::watch::channel(Default::default());
    let mut feed = PeerTurns::subscribe(p.repo.clone(), view);
    let repo = Snapshots::new(&peer)?;
    let turn = repo.clone().checkpoint_for("generate report", true).await?;
    let file = "target/report.txt";
    let declared = [file.into(), "target/unchanged".into(), "target".into()];
    let before = turn.boundary().await?;
    let watch = turn.ignored_targets(&declared);
    fs::create_dir(p.path("target"))?;
    p.write(file, "private content");
    p.write("target/compiler-artifact", "incidental");
    p.write(".idea/workspace.xml", "window state");
    let (inline, observed) = turn
        .verify_targets(&before, true, Some(&declared), watch)
        .await?;
    assert_eq!(
        inline.text.as_str(),
        "Ignored: target/report.txt · Created · 15 B\n"
    );
    assert!(inline.actions.is_empty());
    assert!(inline.ignored_previews.is_empty());
    assert_eq!(observed.edited, [file]);
    assert_eq!(observed.observed, [file]);
    let (files, omitted) = inline.edits.context("missing ignored edit")?.read(&repo)?;
    assert_eq!(omitted, 0);
    assert_eq!(files.len(), 1);
    assert!(files[0].ignored && files[0].text.is_none() && !files[0].deleted);
    let before = turn.boundary().await?;
    let watch = turn.ignored_targets(&declared);
    p.write("target/compiler-artifact", "another build");
    let (unchanged, _) = turn
        .verify_targets(&before, true, Some(&declared), watch)
        .await?;
    assert!(unchanged.edits.is_none() && unchanged.text.is_empty());
    let done = turn.finish().await?;
    assert_eq!(done.text, inline.text);
    assert!(done.actions.is_empty());
    assert_eq!(repo.git(&["ls-files"]).await?, ".gitignore\n");
    assert!(repo.preview(None).await?.steps.is_empty());
    tx.send_replace(idle_peer(&peer));
    let (_, patch) = tokio::time::timeout(std::time::Duration::from_secs(5), feed.next()).await?;
    assert_eq!(patch.as_str(), "Ignored: target/report.txt\n");
    Ok(())
}

#[tokio::test]
async fn ignored_previews_are_local_only_and_span_contiguous_edits() -> Result<()> {
    let mut p = Project::new()?;
    p.repo = p.repo.with_ignored_previews(true);
    p.write(".gitignore", "*.tmp\n");
    p.write("local.tmp", "private old");
    let t = p.coordinated().await?;
    let declared = ["local.tmp".to_owned()];
    for value in ["middle", "private final"] {
        let before = t.boundary().await?;
        let watch = t.ignored_targets(&declared);
        let watch = watch.with_writes(p.writes(&[("local.tmp", value.as_bytes())]));
        p.write("local.tmp", value);
        let (inline, _) = t
            .verify_targets(&before, true, Some(&declared), watch)
            .await?;
        assert!(!inline.ignored_previews.is_empty());
        assert!(!format!("{inline:?}").contains("private"));
        let edits = inline.edits.context("ignored edit")?;
        assert!(!serde_json::to_string(&edits)?.contains("private"));
        assert!(edits.read(&p.repo)?.0[0].text.is_none());
    }
    let mut done = t.finish().await?;
    assert_eq!(done.text.as_str(), "Ignored: local.tmp · Modified · +2 B\n");
    let (a, b) = done
        .ignored_previews
        .take(done.text.trim_end())
        .context("preview")?;
    assert_eq!((&*a, &*b), ("private old", "private final"));
    assert!(done.actions.is_empty());
    assert!(!fs::read_to_string(p.session.dir.join("snapshots.json"))?.contains("private"));
    assert_eq!(p.repo.git(&["ls-files"]).await?, ".gitignore\n");
    Ok(())
}

#[tokio::test]
async fn ignored_preview_skips_binary_oversize_and_unobserved_changes() -> Result<()> {
    let p = Project::new()?;
    p.write(".gitignore", "*.tmp\n");
    let t = p
        .repo
        .clone()
        .with_ignored_previews(true)
        .checkpoint("edit")
        .await?;
    let declared = ["local.tmp".into(), "binary.tmp".into(), "big.tmp".into()];
    let before = t.boundary().await?;
    let watch = t.ignored_targets(&declared);
    p.write("local.tmp", "one");
    let watch = watch.with_writes(p.writes(&[
        ("local.tmp", b"one"),
        ("binary.tmp", b"a\0b"),
        ("big.tmp", &vec![b'x'; (256 << 10) + 1]),
    ]));
    p.write("binary.tmp", b"a\0b");
    p.write("big.tmp", vec![b'x'; (256 << 10) + 1]);
    let (mut d, _) = t
        .verify_targets(&before, false, Some(&declared), watch)
        .await?;
    assert!(
        d.ignored_previews
            .take("Ignored: local.tmp · Created · 3 B")
            .is_some()
    );
    assert!(d.ignored_previews.is_empty());
    p.write("local.tmp", "outside");
    let before = t.boundary().await?;
    let watch = t.ignored_targets(&declared);
    p.write("local.tmp", "two");
    let watch = watch.with_writes(p.writes(&[("local.tmp", b"two")]));
    let (d, _) = t
        .verify_targets(&before, false, Some(&declared), watch)
        .await?;
    assert_eq!(d.text.as_str(), "Ignored: local.tmp · Modified · -4 B\n");
    assert!(!d.ignored_previews.is_empty());
    assert!(t.finish().await?.ignored_previews.is_empty());
    Ok(())
}

#[tokio::test]
async fn ignored_preview_budget_counts_both_sides_across_commands() -> Result<()> {
    let p = Project::new()?;
    p.write(".gitignore", "*.tmp\n");
    let file = "local.tmp";
    let declared = [file.into()];
    p.write(file, vec![b'a'; 256 << 10]);
    let t = p
        .repo
        .clone()
        .with_ignored_previews(true)
        .checkpoint("edit")
        .await?;
    // Eight pairs of 256 KiB images exhaust the 4 MiB turn budget.
    for i in 0..9 {
        let before = t.boundary().await?;
        let watch = t.ignored_targets(&declared);
        let data = vec![b'b' + i; if i == 8 { 1 } else { 256 << 10 }];
        p.write(file, &data);
        let watch = watch.with_writes(p.writes(&[(file, &data)]));
        let (d, _) = t
            .verify_targets(&before, false, Some(&declared), watch)
            .await?;
        assert!(d.text.starts_with("Ignored: local.tmp · Modified"));
        assert_eq!(d.ignored_previews.is_empty(), i == 8);
    }
    assert!(t.finish().await?.ignored_previews.is_empty());
    Ok(())
}

#[tokio::test]
async fn selective_undo_preserves_unclaimed_and_later_edits() -> Result<()> {
    for undeclared in [false, true] {
        let p = Project::new()?;
        p.write("file", "base\n2\n3\n4\n5\n6\n7\n");
        let turn = p.coordinated().await?;
        let start = turn.boundary().await?;
        p.write("file", "ours\n2\n3\n4\n5\n6\n7\n");
        turn.verified(&start, true, Some(&["file".into()])).await?;
        let gap = turn.boundary().await?;
        p.write("file", "ours\n2\n3\n4\n5\n6\nexternal\n");
        if undeclared {
            turn.verified(&gap, true, Some(&[])).await?;
        }
        p.write("other", "unrelated\n");
        let diff = turn.finish().await?;
        assert!(diff.text.contains("+external") && diff.text.contains("+unrelated"));
        assert_eq!(diff.actions.len(), 1);
        let restore = &diff.actions["M file"];
        assert!(restore.local_only());
        assert!(p.repo.preview(None).await?.steps.is_empty());
        p.write("file", "later\n2\n3\n4\n5\n6\nexternal\n");
        assert!(restore.apply(&p.session).await.is_err());
        assert!(p.read("file").starts_with("later"));
        p.write("file", "ours\n2\n3\nlater\n5\n6\nexternal\n");
        let event = restore.apply(&p.session).await?;
        let remaining = event.remaining.context("remaining external patch")?;
        assert!(remaining.text.contains("+external") && !remaining.text.contains("later"));
        assert!(remaining.actions.is_empty());
        assert_eq!(p.read("file"), "base\n2\n3\nlater\n5\n6\nexternal\n");
        assert!(restore.apply(&p.session).await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn selective_undo_refuses_overlapping_turn_edits() -> Result<()> {
    let p = Project::new()?;
    p.write("file", "base\n");
    let turn = p.coordinated().await?;
    let before = turn.boundary().await?;
    p.write("file", "ours\n");
    turn.verified(&before, true, Some(&["file".into()])).await?;
    p.write("file", "external\n");
    let diff = turn.finish().await?;
    assert!(diff.actions.is_empty());
    assert_eq!(p.read("file"), "external\n");
    Ok(())
}

#[tokio::test]
async fn mixed_undo_rechecks_peers_and_reverses_multiple_local_intervals() -> Result<()> {
    let p = Project::new()?;
    p.write("file", "base\n2\n3\n4\n5\n6\n7\n");
    let t = p.coordinated().await?;
    for version in ["one", "two"] {
        let from = t.boundary().await?;
        p.write("file", format!("{version}\n2\n3\n4\n5\n6\n7\n"));
        t.verified(&from, true, Some(&["file".into()])).await?;
    }
    p.write("file", "two\n2\n3\n4\n5\n6\nother\n");
    let summary = t.finish().await?;
    let saved = serde_json::to_vec(&summary.actions)?;
    let reopened: Checkpoints = serde_json::from_slice(&saved)?;
    let action = &reopened["M file"];
    let other = p.peer().await?;
    let peer = Snapshots::new(&other)?.checkpoint_for("read", true).await?;
    assert!(action.apply(&p.session).await.is_err());
    assert!(p.read("file").starts_with("two"));
    peer.finish().await?;
    action.apply(&p.session).await?;
    assert_eq!(p.read("file"), "base\n2\n3\n4\n5\n6\nother\n");
    Ok(())
}

#[tokio::test]
async fn ignored_previews_require_declared_direct_writes_matching_the_final_text() -> Result<()> {
    let p = Project::new()?;
    p.write(".gitignore", "/target/\n");
    fs::create_dir(p.path("target"))?;
    p.write("target/deleted", "private old\n");
    p.write("target/modified", "");
    let t = p
        .repo
        .clone()
        .with_ignored_previews(true)
        .checkpoint("report")
        .await?;
    let declared = [
        "target/report".into(),
        "target/deleted".into(),
        "target/modified".into(),
        "target/build.txt".into(),
        "target/overwritten".into(),
        "target/.env.local".into(),
        "target/control".into(),
    ];
    let before = t.boundary().await?;
    let watch = t.ignored_targets(&declared);
    p.write("target/report", "private report\n");
    p.write("target/modified", "private new\n");
    p.write("target/incidental", "unrelated\n");
    p.write("target/build.txt", "build log");
    p.write("target/overwritten", "built");
    p.write("target/.env.local", "token");
    p.write("target/control", b"a\x01b");
    let watch = watch.with_writes(p.writes(&[
        ("target/report", b"intermediate"),
        ("target/report", b"private report\n"),
        ("target/modified", b"private new\n"),
        ("target/incidental", b"unrelated\n"),
        ("target/overwritten", b"draft"),
        ("target/.env.local", b"token"),
        ("target/control", b"a\x01b"),
    ]));
    fs::remove_file(p.path("target/deleted"))?;
    let (inline, _) = t
        .verify_targets(&before, false, Some(&declared), watch)
        .await?;
    for diff in [inline, t.finish().await?] {
        assert!(!diff.text.contains("incidental"));
        assert!(!format!("{diff:?}").contains("private"));
        assert!(diff.actions.is_empty());
        let files: Vec<_> = diff
            .ignored_previews
            .into_files()
            .map(|(_, f)| f.label)
            .collect();
        assert_eq!(files, ["M target/modified", "A target/report"]);
    }
    Ok(())
}
