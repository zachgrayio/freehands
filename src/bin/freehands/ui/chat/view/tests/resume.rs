use super::*;

#[tokio::test]
async fn resume_restores_the_original_patch_and_last_turn_without_using_model_history() {
    use crate::ui::chat::history;
    use freehands::session::{Mode, Session};
    let home = tempfile::tempdir().expect("tempdir");
    let open = |id: Option<&str>| {
        Session::open(
            home.path(),
            home.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            id,
        )
        .expect("open session")
    };
    let mut session = open(None);
    session.save().await.expect("save session");
    let id = session.meta.id.clone();
    let model = session.dir.join("transcript.json");
    let before = std::fs::read(&model).expect("read transcript before");
    session
        .journal("user", "change it")
        .await
        .expect("journal user");
    session
        .journal("assistant", "done")
        .await
        .expect("journal assistant");
    let patch = "M file.rs +1 -1\n@@ -1,2 +1,2 @@\n context\n-old\n+new\n";
    freehands::session::journal::record_diff(
        "diff",
        &session,
        "Edited 1 file".into(),
        patch.to_owned().into(),
        Default::default(),
    )
    .await
    .expect("record diff");
    assert_eq!(std::fs::read(model).expect("read transcript after"), before);
    drop(session);
    let session = open(Some(&id));
    let mut ui = Ui::default();
    history::replay(&mut ui.feed, &session.dir, &Default::default()).expect("replay history");
    let preview = snapshot(&mut ui, 80, 24);
    assert!(preview.contains("1 file · +1 −1") && !preview.contains("@@"));
    click(&mut ui, &preview, "file.rs");
    let full = snapshot(&mut ui, 80, 24);
    assert!(full.contains("@@ -1,2") && full.contains("Collapse"));
    let mut t = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
    t.draw(|f| ui.render(f, None)).expect("draw ui");
    let p = ui.theme.palette();
    for (text, color) in [("-old", p.error), ("+new", p.good)] {
        let (y, row) = full
            .lines()
            .enumerate()
            .find(|(_, row)| row.contains(text))
            .expect("diff text row");
        let x = row
            .split_once(text)
            .expect("diff text offset")
            .0
            .chars()
            .count();
        assert_eq!(t.backend().buffer()[(x as u16, y as u16)].fg, color);
    }
    session
        .journal("user", "no changes")
        .await
        .expect("journal user");
    session
        .journal("diff", "../invalid")
        .await
        .expect("journal invalid diff");
    session
        .journal("assistant", "later answer")
        .await
        .expect("journal assistant");
    let mut ui = Ui::default();
    history::replay(&mut ui.feed, &session.dir, &Default::default()).expect("replay history");
    let screen = snapshot(&mut ui, 80, 32);
    assert!(
        screen.contains("1 file · +1 −1")
            && screen.contains("Saved diff unavailable")
            && screen.contains("later answer")
    );
}

#[test]
fn resume_divider_is_padded_and_shrinks_without_wrapping() {
    let mut ui = Ui::default();
    ui.feed.markdown("earlier");
    ui.feed.resumed(ModelLabel::new("model", "high"), 18, 42);
    ui.feed.user("later");
    for width in [24, 80] {
        let text = snapshot(&mut ui, width, 24);
        let rows = text.lines().collect::<Vec<_>>();
        let i = rows
            .iter()
            .position(|row| row.contains("• Resumed"))
            .expect("resumed divider row");
        assert!(rows[i - 1].trim().is_empty() && rows[i + 1].trim().is_empty());
        assert!(rows[i - 2].contains("earlier") && rows[i + 2].contains("later"));
        assert_eq!(rows[i].contains("18 calls · model •••◦ · 42%"), width == 80);
    }
}

#[tokio::test]
async fn resumed_file_actions_default_to_no_and_restore_the_selected_boundary() -> anyhow::Result<()>
{
    use crate::ui::chat::{Input, history};
    use freehands::session::{Mode, Session, journal, undo::Snapshots};
    use std::fs;
    let home = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a file.txt");
    let open = |id: Option<&str>| {
        Session::open(
            home.path(),
            project.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            id,
        )
    };
    let mut session = open(None)?;
    session.save().await?;
    let id = session.meta.id.clone();
    fs::write(&file, "first\n")?;
    let turn = Snapshots::new(&session)?.checkpoint("change").await?;
    fs::write(&file, "middle\n")?;
    let middle = turn.boundary().await?;
    fs::write(&file, "last\nextra\n")?;
    for (role, diff) in [
        ("inline_diff", turn.command(&middle, false).await?),
        ("diff", turn.finish().await?),
    ] {
        journal::record_diff(role, &session, "Changes".into(), diff.text, diff.actions).await?;
    }
    drop(turn);
    drop(session);
    let session = open(Some(&id))?;
    let mut ui = Ui::default();
    ui.prompt.set("still here");
    history::replay(&mut ui.feed, &session.dir, &Default::default())?;
    let screen = snapshot(&mut ui, 80, 32);
    assert_eq!(screen.matches("Undo").count(), 2);
    // Expand the summary (second disclosure) before rejecting the last command.
    let (y, row) = screen
        .lines()
        .enumerate()
        .filter(|(_, row)| row.contains("M a file.txt"))
        .last()
        .expect("summary file row");
    let x = row
        .split_once("M a file.txt")
        .expect("summary file offset")
        .0
        .chars()
        .count() as u16;
    mouse(&mut ui, MouseEventKind::Down(Left), x, y as u16);
    mouse(&mut ui, MouseEventKind::Up(Left), x, y as u16);
    let screen = snapshot(&mut ui, 80, 32);
    assert!(
        screen
            .split_once("╭─ Changes")
            .expect("changes summary section")
            .1
            .contains("+extra")
    );
    let enter = || InputEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    click(&mut ui, &screen, "Undo");
    let modal = snapshot(&mut ui, 80, 32);
    assert!(modal.contains("Undo command change?") && modal.contains("a file.txt"));
    assert!(matches!(ui.input(enter()), Input::None));
    assert_eq!(snapshot(&mut ui, 80, 32), screen);
    assert_eq!(
        fs::read_to_string(&file)?.replace(char::from(13), ""),
        "last\nextra\n"
    );
    click(&mut ui, &screen, "Undo");
    let modal = snapshot(&mut ui, 80, 32);
    let (y, line) = modal
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(" Yes "))
        .expect("yes button row");
    let x = line
        .split_once(" Yes ")
        .expect("yes button offset")
        .0
        .chars()
        .count() as u16;
    mouse(&mut ui, MouseEventKind::Down(Left), x, y as u16);
    let Input::Undo(command) = ui.input(InputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Up(Left),
        column: x,
        row: y as u16,
        modifiers: KeyModifiers::NONE,
    })) else {
        panic!("expected command restore")
    };
    ui.rejected(&session, command.apply(&session).await?).await;
    assert_eq!(
        fs::read_to_string(&file)?.replace(char::from(13), ""),
        "middle\n"
    );
    let screen = snapshot(&mut ui, 80, 32);
    let (_, summary) = screen
        .split_once("╭─ Changes")
        .expect("changes summary section");
    assert!(summary.contains("1 file · +1 −1"), "{screen}");
    assert!(summary.contains("+middle") && !summary.contains("+extra"));
    let mut resumed = Ui::default();
    history::replay(&mut resumed.feed, &session.dir, &Default::default())?;
    std::mem::swap(&mut ui.feed, &mut resumed.feed);
    let screen = snapshot(&mut ui, 80, 32);
    assert!(
        screen
            .split_once("╭─ Changes")
            .expect("changes summary section")
            .1
            .contains("1 file · +1 −1")
    );
    let screen = snapshot(&mut ui, 42, 32);
    assert_eq!(screen.matches("Rejected").count(), 1);
    assert_eq!(screen.matches("Undo").count(), 1);
    click(&mut ui, &screen, "Rejected");
    assert_eq!(snapshot(&mut ui, 42, 32), screen);
    click(&mut ui, &screen, "Undo");
    assert!(snapshot(&mut ui, 42, 32).contains("Undo turn change?"));
    key(&mut ui, KeyCode::Right);
    let Input::Undo(turn) = ui.input(enter()) else {
        panic!("expected turn restore")
    };
    std::fs::write(&file, "external")?;
    assert!(turn.apply(&session).await.is_err());
    assert_eq!(fs::read_to_string(&file)?, "external");
    fs::write(&file, "middle\n")?;
    ui.rejected(&session, turn.apply(&session).await?).await;
    let mut resumed = Ui::default();
    history::replay(&mut resumed.feed, &session.dir, &Default::default())?;
    let screen = snapshot(&mut resumed, 80, 32);
    assert_eq!(screen.matches("Rejected").count(), 2);
    assert!(!screen.contains("Undo"));
    assert_eq!(
        fs::read_to_string(&file)?.replace(char::from(13), ""),
        "first\n"
    );
    assert_eq!(ui.prompt.area.lines(), ["still here"]);
    Ok(())
}

#[tokio::test]
async fn git_update_loads_on_first_visible_frame_and_expands_read_only() -> anyhow::Result<()> {
    use crate::ui::chat::history;
    use freehands::session::{Mode, Session, undo::Snapshots};
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let mut session = Session::open(
        home.path(),
        dir.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    session.save().await?;
    let db = git2::Repository::init(dir.path())?;
    let commit = |contents: &str| -> anyhow::Result<()> {
        let who = git2::Signature::now("test", "test@example.com")?;
        let parent = db.head().ok().and_then(|h| h.peel_to_commit().ok());
        let mut tree = db.treebuilder(None)?;
        tree.insert("pulled.md", db.blob(contents.as_bytes())?, 0o100644)?;
        db.commit(
            Some("HEAD"),
            &who,
            &who,
            "update",
            &db.find_tree(tree.write()?)?,
            &parent.iter().collect::<Vec<_>>(),
        )?;
        std::fs::write(dir.path().join("pulled.md"), contents)?;
        Ok(())
    };
    commit("old\n")?;
    let turn = Snapshots::new(&session)?
        .checkpoint_for("pull", true)
        .await?;
    commit("incoming\n")?;
    let diff = turn.finish().await?;
    assert!(diff.text.is_empty());
    session
        .journal("git_update", &serde_json::to_string(&diff.git_updates[0])?)
        .await?;
    commit("later\n")?;
    let mut ui = Ui::default();
    history::replay(&mut ui.feed, &session.dir, &Default::default())?;
    let loading = snapshot(&mut ui, 100, 30);
    assert!(loading.contains("External Git update"));
    tokio::time::timeout(std::time::Duration::from_secs(10), ui.feed.content_loaded()).await?;
    let list = snapshot(&mut ui, 100, 30);
    assert!(
        list.contains("M pulled.md") && list.contains("+1 −1"),
        "{list}"
    );
    click(&mut ui, &list, "pulled.md");
    let open = snapshot(&mut ui, 100, 30);
    assert!(
        open.contains("+incoming") && !open.contains("+later") && !open.contains("Undo"),
        "{open}"
    );
    Ok(())
}

#[test]
fn narrow_fork_divider_keeps_model_before_zero_call_count() {
    let mut ui = Ui::default();
    ui.feed
        .resumed(ModelLabel::new("gpt-6.3-astra", "low"), 0, 42);
    let text = snapshot(&mut ui, 40, 24);
    assert!(
        text.lines()
            .any(|row| row.contains("Resumed · gpt-6.3-astra")),
        "{text}"
    );
}

#[test]
fn worktree_handoff_replaces_the_cached_checkout_banner() {
    let mut ui = sample();
    assert!(snapshot(&mut ui, 100, 33).contains("~/projects/freehands"));
    ui.show_workspace(std::path::Path::new("/other/checkout"));
    ui.feed.relocate(std::path::Path::new("/other/checkout"));
    let screen = snapshot(&mut ui, 100, 33);
    assert!(screen.contains("/other/checkout"));
    assert!(!screen.contains("~/projects/freehands"));
    assert!(screen.contains("List files"));
}
