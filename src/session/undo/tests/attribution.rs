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
    let (inline, _, _) = t.verified(&before, true, Some(&["same".into()])).await?;
    let diff = t.finish().await?;
    assert!(diff.text.contains("Unknown: same"), "{}", diff.text);
    assert!(diff.actions.is_empty() && inline.actions.is_empty());
    let repo = Snapshots::new(&p.session)?;
    assert!(repo.preview(None).await?.steps.is_empty());
    assert!(repo.changes(false, "").await?.contains("Unknown: same"));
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
    assert!(diff.text.contains("Unknown: file"));
    assert!(diff.actions.is_empty());
    assert!(p.repo.preview(None).await?.steps.is_empty());
    Ok(())
}
