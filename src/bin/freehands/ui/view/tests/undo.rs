use super::*;

#[tokio::test]
async fn undo_marks_matching_file_rows_then_turn_undo_marks_the_whole_border() -> anyhow::Result<()>
{
    use freehands::session::{Mode, Session, undo::Snapshots};
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let session = Session::open(
        home.path(),
        dir.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    let repo = Snapshots::new(&session)?;
    let turn = repo.clone().checkpoint("create").await?;
    let before = turn.boundary().await?;
    for path in ["a.txt", "b.txt"] {
        std::fs::write(dir.path().join(path), "data")?;
    }
    let inline = turn.command(&before, false).await?;
    let undo = inline.actions["A a.txt"].clone();
    let summary = turn.finish().await?;
    let mut ui = Ui::default();
    ui.feed.inline_diff(inline.text);
    ui.feed.checkpoints(inline.actions);
    ui.feed.diff("Turn changes", summary.text, false);
    ui.feed.checkpoints(summary.actions);
    ui.rejected(&session, undo.apply(&session).await?).await;
    let screen = snapshot(&mut ui, 80, 32);
    assert_eq!(screen.matches("Rejected").count(), 2);
    assert_eq!(screen.matches("Undo").count(), 2);
    assert!(
        screen
            .split_once("╭─ Turn changes")
            .expect("turn changes section")
            .1
            .contains("1 file · +1 −0"),
        "{screen}"
    );
    let p = ui.theme.palette();
    let mut t = Terminal::new(TestBackend::new(80, 32))?;
    t.draw(|f| ui.render(f, None))?;
    for (y, row) in screen.lines().enumerate() {
        let cell = |x| &t.backend().buffer()[(x, y as u16)];
        if let Some((left, _)) = row.split_once("Rejected") {
            assert!(row.contains("a.txt"));
            assert_eq!(cell(6).fg, p.muted);
            let status = cell(left.chars().count() as u16);
            assert_eq!(status.fg, p.muted);
            assert!(!status.modifier.contains(Modifier::UNDERLINED));
        } else if row.contains("b.txt") || row.contains("╭─ Turn changes") {
            assert_eq!(cell(6).fg, p.warn);
        }
    }
    let plan = repo.preview(None).await?;
    repo.undo(&plan, false).await?;
    ui.rejected(&session, plan.rejection()).await;
    let screen = snapshot(&mut ui, 80, 32);
    assert!(screen.contains("0 files · +0 −0"), "{screen}");
    assert_eq!(screen.matches("Rejected").count(), 4);
    assert!(!screen.contains("Undo"));
    t.draw(|f| ui.render(f, None))?;
    let y = screen
        .lines()
        .position(|s| s.contains("╭─ Turn changes"))
        .expect("turn changes row");
    assert_eq!(t.backend().buffer()[(6, y as u16)].fg, p.muted);
    Ok(())
}

#[tokio::test]
async fn undoing_a_delete_can_bring_a_canceled_addition_back_into_the_turn_summary()
-> anyhow::Result<()> {
    use crate::ui::history;
    use freehands::session::{Mode, Session, journal, undo::Snapshots};
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    for other in [false, true] {
        let session = Session::open(
            home.path(),
            dir.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let turn = Snapshots::new(&session)?.checkpoint("edit").await?;
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "first\nsecond\n")?;
        let before = turn.boundary().await?;
        std::fs::remove_file(&file)?;
        let deletion = turn.command(&before, false).await?;
        let actions = journal::record_diff(
            "inline_diff",
            &session,
            "Workspace".into(),
            deletion.text,
            deletion.actions,
        )
        .await?;
        if other {
            std::fs::write(dir.path().join("b.txt"), "other\n")?;
        }
        let full = turn.finish().await?;
        if other {
            journal::record_diff(
                "diff",
                &session,
                "Turn changes".into(),
                full.text,
                full.actions,
            )
            .await?;
        } else {
            assert!(full.text.is_empty());
        }
        let mut ui = Ui::default();
        history::replay(&mut ui.feed, &session.dir, &Default::default())?;
        ui.rejected(&session, actions["D a.txt"].apply(&session).await?)
            .await;
        let screen = snapshot(&mut ui, 80, 32);
        let mut resumed = Ui::default();
        history::replay(&mut resumed.feed, &session.dir, &Default::default())?;
        assert_eq!(snapshot(&mut resumed, 80, 32), screen);
        assert_eq!(screen.matches("╭─ Turn changes").count(), 1);
        let (inline, end) = screen
            .split_once("╭─ Turn changes")
            .expect("turn changes section");
        assert!(inline.contains("Rejected"));
        assert!(
            end.contains("A a.txt")
                && end.contains(if other {
                    "2 files · +3 −0"
                } else {
                    "1 file · +2 −0"
                })
        );
        std::fs::remove_file(file)?;
    }
    Ok(())
}
