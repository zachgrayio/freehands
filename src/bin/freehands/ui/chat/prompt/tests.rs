use super::*;
#[test]
fn notebook_presentation_and_code_view_are_distinct() {
    for name in ["code", "notebook"] {
        assert_eq!(
            Slash::from_str(name, false).expect("code command").name(),
            name
        );
    }
}
fn key(code: Key) -> Event {
    Event::Key(crossterm::event::KeyEvent::new(code, Mod::NONE))
}
#[test]
fn interrupt_then_quit_survives_turn_cleanup() {
    let mut p = Prompt::default();
    p.set("/he");
    p.suggest();
    let ctrl = |kind| {
        Event::Key(crossterm::event::KeyEvent::new_with_kind(
            Key::Char('c'),
            Mod::CONTROL,
            kind,
        ))
    };
    assert!(matches!(p.input(ctrl(KeyEventKind::Press)), Input::Cancel));
    assert!(p.menu.is_empty() && p.quit_armed());
    assert_eq!(p.area.lines(), &["/he"]);
    p.stopping = Some("Build".into());
    p.set("restored draft");
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(matches!(p.input(ctrl(kind)), Input::None));
    }
    assert!(matches!(p.input(ctrl(KeyEventKind::Press)), Input::Cancel));
    assert!(p.stopping.is_none() && p.quit_armed());
    assert!(matches!(p.input(ctrl(KeyEventKind::Press)), Input::Quit));
}
#[tokio::test]
async fn expired_interrupt_rearms_instead_of_quitting() {
    let mut p = Prompt::default();
    let ctrl = |c| Event::Key(crossterm::event::KeyEvent::new(Key::Char(c), Mod::CONTROL));
    p.quit_until = Some(Instant::now());
    assert!(matches!(p.input(ctrl('c')), Input::Cancel));
    p.quit_until = Some(Instant::now());
    p.expire_quit().await;
    assert!(p.quit_until.is_none());
    assert!(matches!(p.input(ctrl('q')), Input::Quit));
}
#[test]
fn inline_mention_preserves_suffix_and_unicode() {
    let mut p = Prompt {
        files: Files::new(std::path::Path::new("."), vec!["src/main.rs".into()]).into(),
        ..Default::default()
    };
    p.set("λ @ma end");
    for _ in 0..4 {
        p.input(key(Key::Left));
    }
    assert_eq!(p.menu, ["@src/main.rs"]);
    p.input(key(Key::Tab));
    assert_eq!(p.area.lines(), ["λ @src/main.rs  end"]);
}
#[test]
fn exact_name_wins_over_longer_prefix() {
    let mut p = Prompt::default();
    p.set("/mode");
    p.suggest();
    assert!(matches!(p.input(key(Key::Enter)),Input::Submit(s) if s=="/mode"));
}
#[test]
fn escape_closes_menu_before_interrupting() {
    let mut p = Prompt::default();
    p.set("/mod");
    p.suggest();
    assert!(!p.menu.is_empty());
    assert!(matches!(p.input(key(Key::Esc)), Input::None));
    assert!(matches!(p.input(key(Key::Esc)), Input::Cancel));
}

#[test]
fn model_picker_keeps_current_model_before_and_after_discovery() {
    let mut p = Prompt {
        current_model: "custom".into(),
        ..Default::default()
    };
    p.set("/model ");
    p.suggest();
    assert_eq!(p.menu, ["/model custom"]);
    p.models = vec!["second".into(), "custom".into()];
    p.suggest();
    assert_eq!(p.menu, ["/model custom", "/model second"]);
    assert!(p.describe(&p.menu[0]).contains("Current model"));
    p.input(key(Key::Char('x')));
    assert!(p.menu.is_empty() && p.model_picker_open);
    p.models.push("xlarge".into());
    p.suggest();
    assert_eq!(p.menu, ["/model xlarge"]);
    p.input(key(Key::Esc));
    assert!(!p.model_picker_open);
}

#[tokio::test]
async fn mention_refresh_finds_new_files_and_stays_idle_after_escape() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut index = FileIndex::default();
    let mut p = Prompt::default();
    p.replace_files(index.changed(dir.path(), false).await?);
    p.set("open @fresh");
    p.suggest();
    assert!(p.mentioning && p.menu.is_empty());
    std::fs::write(dir.path().join("fresh.rs"), "")?;
    p.replace_files(
        tokio::time::timeout(
            Duration::from_secs(10),
            index.changed(dir.path(), p.mentioning),
        )
        .await??,
    );
    assert_eq!(p.menu, ["@fresh.rs"]);
    p.input(key(Key::Esc));
    assert!(!p.mentioning);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), index.changed(dir.path(), false))
            .await
            .is_err()
    );
    p.replace_files(p.files.clone());
    assert!(p.menu.is_empty());
    Ok(())
}
