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
    let mut usage = freehands::shell::ProcessReport::default();
    usage.usage = (Some(5.), Some(80.));
    ui.event(Update::Tool {
        resources: tokio::sync::watch::channel(usage).1,
        tool: "bash"
            .parse::<freehands::shell::ToolMode>()
            .expect("provider ID"),
        id: "edit".into(),
        title: "change".into(),
        command: "write".into(),
    });
    ui.feed.inline_diff(inline.text);
    ui.feed.checkpoints(inline.actions);
    ui.feed.diff("Turn edits", summary.text, false);
    ui.feed.checkpoints(summary.actions);
    ui.rejected(&session, undo.apply(&session).await?).await;
    let screen = snapshot(&mut ui, 80, 32);
    assert_eq!(screen.matches("Rejected").count(), 2);
    assert_eq!(screen.matches("Undo").count(), 2);
    assert!(
        screen
            .split_once("╭─ Turn edits")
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
        if let Some((left, _)) = row.split_once("Undo") {
            let start = left.chars().count() as u16;
            let meter = screen.lines().find(|r| r.contains("RAM")).expect("RAM");
            assert_eq!(start + 4, meter.trim_end().chars().count() as u16);
            assert!((start..start + 4).all(|x| cell(x).modifier.contains(Modifier::UNDERLINED)));
        }
        if let Some((left, _)) = row.split_once("Rejected") {
            assert!(row.contains("a.txt"));
            assert_eq!(cell(6).fg, p.muted);
            let status = cell(left.chars().count() as u16);
            assert_eq!(status.fg, p.muted);
            assert!(!status.modifier.contains(Modifier::UNDERLINED));
        } else if row.contains("b.txt") || row.contains("╭─ Turn edits") {
            assert_eq!(cell(6).fg, p.warn);
        }
    }
    ui.feed.end_tools();
    let collapsed = snapshot(&mut ui, 80, 32);
    assert!(collapsed.contains("▸ Tasks (1)") && !collapsed.contains("RAM"));
    assert_eq!(collapsed.matches("Undo").count(), 1);
    let plan = repo.preview(None).await?;
    repo.undo(&plan, false).await?;
    ui.rejected(&session, plan.rejection()).await;
    let screen = snapshot(&mut ui, 80, 32);
    assert!(screen.contains("0 files · +0 −0"), "{screen}");
    assert_eq!(screen.matches("Rejected").count(), 2);
    click(&mut ui, &screen, "▸ Tasks (1)");
    let screen = snapshot(&mut ui, 80, 32);
    assert_eq!(screen.matches("Rejected").count(), 4);
    assert!(!screen.contains("Undo"));
    t.draw(|f| ui.render(f, None))?;
    let y = screen
        .lines()
        .position(|s| s.contains("╭─ Turn edits"))
        .expect("turn changes row");
    assert_eq!(t.backend().buffer()[(6, y as u16)].fg, p.muted);
    Ok(())
}

#[tokio::test]
async fn undoing_a_delete_can_bring_a_canceled_addition_back_into_the_turn_summary()
-> anyhow::Result<()> {
    use crate::ui::chat::history;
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
                "Turn edits".into(),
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
        assert_eq!(screen.matches("╭─ Turn edits").count(), 1);
        let (inline, end) = screen
            .split_once("╭─ Turn edits")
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

#[tokio::test]
async fn large_diff_retains_file_undo_and_updates_the_collapsed_total() -> anyhow::Result<()> {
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
    let turn = Snapshots::new(&session)?.checkpoint("large change").await?;
    for i in 0..8 {
        std::fs::write(dir.path().join(format!("item-{i}.txt")), "test\n")?;
    }
    let changes = turn.finish().await?;
    let mut mixed = Ui::default();
    mixed.feed.diff(
        "Turn edits",
        "A item-0.txt +1 -0\n+local\nShared: item-1.txt\nA item-1.txt +1 -0\n+shared content\n"
            .to_owned()
            .into(),
        false,
    );
    mixed.feed.checkpoints(changes.actions.clone());
    let screen = snapshot(&mut mixed, 88, 30);
    assert_eq!(screen.matches("item-1.txt").count(), 1);
    let local = screen
        .lines()
        .find(|r| r.contains("item-0.txt"))
        .expect("local file");
    let shared = screen
        .lines()
        .find(|r| r.contains("item-1.txt"))
        .expect("shared file");
    assert!(local.contains("Undo") && !shared.contains("Undo"));
    assert!(
        screen.contains("Other changes") && !screen.contains("Shared:") && shared.contains("+1 −0")
    );
    assert_eq!(local.find("+1 −0"), shared.find("+1 −0"));
    click(&mut mixed, &screen, "item-1.txt");
    assert!(snapshot(&mut mixed, 88, 30).contains("+shared content"));
    let mut ui = Ui::default();
    ui.feed.diff("Turn edits", changes.text, false);
    ui.feed.checkpoints(changes.actions);
    let files = snapshot(&mut ui, 88, 36);
    assert!(files.contains("8 files · +8 −0"));
    assert_eq!(files.matches("Undo").count(), 3);
    click(&mut ui, &files, "Show 5 more");
    let files = snapshot(&mut ui, 88, 36);
    assert_eq!(files.matches("Undo").count(), 8);
    let (y, row) = files
        .lines()
        .enumerate()
        .find(|(_, s)| s.contains("item-3.txt"))
        .expect("file row");
    let x = row
        .split_once("Undo")
        .expect("undo button")
        .0
        .chars()
        .count();
    let (restore, inline) = ui
        .feed
        .click(ratatui::layout::Position::new(x as u16, y as u16))
        .expect("active undo");
    assert!(!inline);
    let undo = restore.clone();
    click(&mut ui, &files, "Turn edits");
    ui.rejected(&session, undo.apply(&session).await?).await;
    assert!(!dir.path().join("item-3.txt").exists());
    let after = snapshot(&mut ui, 88, 36);
    assert!(after.contains("7 files · +7 −0 · 1 rejected") && !after.contains("item-3.txt"));
    click(&mut ui, &after, "7 files");
    let files = snapshot(&mut ui, 88, 36);
    assert_eq!(files.matches("Undo").count(), 7);
    assert!(
        files
            .lines()
            .any(|s| s.contains("item-3.txt") && s.contains("Rejected"))
    );
    Ok(())
}

#[test]
fn mixed_undo_button_has_its_own_hit_target_and_aligned_counts() -> anyhow::Result<()> {
    let mut ui = Ui::default();
    ui.feed.diff(
        "Turn edits",
        "Shared: mixed\nM mixed +1 -1\n-old\n+new\nM local +1 -1\n-old\n+local\n"
            .to_owned()
            .into(),
        false,
    );
    let mut saved = freehands::session::undo::Checkpoints::new();
    for path in ["mixed", "local"] {
        let action = serde_json::from_value(serde_json::json!({
            "turn": "test", "before": "test", "after": "test2", "status": "M",
            "path": path, "local_only": path == "mixed"
        }))?;
        saved.insert(format!("M {path}"), action);
    }
    ui.feed.checkpoints(saved);
    let screen = snapshot(&mut ui, 80, 26);
    let (y, mixed) = screen
        .lines()
        .enumerate()
        .find(|(_, row)| row.contains("Undo ours"))
        .expect("selective action");
    let local = screen
        .lines()
        .find(|row| row.contains("M local"))
        .expect("local");
    assert!(local.contains("Undo") && !local.contains("ours"));
    assert_eq!(local.find("+1 −1"), mixed.find("+1 −1"));
    let x = mixed
        .split_once("Undo ours")
        .expect("button")
        .0
        .chars()
        .count();
    let (action, inline) = ui
        .feed
        .click(ratatui::layout::Position::new(x as u16, y as u16))
        .expect("click");
    assert!(action.local_only() && !inline && action.path == "mixed");
    Ok(())
}
