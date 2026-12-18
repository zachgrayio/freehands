//! Test actual object/mode transitions and durable attribution on reopen.
use super::*;

impl Project {
    async fn peer(&self) -> Result<Session> {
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
