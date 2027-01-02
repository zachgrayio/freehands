use super::*;
use crate::ui::shared::theme::Theme;
use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::buffer::Buffer;

fn press(menu: &mut Menu, code: Key) {
    menu.input(Event::Key(KeyEvent::new(code, Mod::empty())));
}
fn ctrl(menu: &mut Menu, c: char) {
    menu.input(Event::Key(KeyEvent::new(Key::Char(c), Mod::CONTROL)));
}
fn render(menu: &mut Menu, w: u16, h: u16) -> String {
    let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
    menu.draw(&mut buf, Theme::default().palette());
    buf.content
        .chunks(w.into())
        .map(|line| line.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}
fn click(menu: &mut Menu, label: &str) {
    let screen = render(menu, 108, 34);
    let (row, col) = screen
        .lines()
        .enumerate()
        .find_map(|(row, s)| s.find(label).map(|i| (row, s[..i].chars().count())))
        .expect("button");
    menu.input(Event::Mouse(MouseEvent {
        kind: Mouse::Down(MouseButton::Left),
        column: col as u16,
        row: row as u16,
        modifiers: Mod::empty(),
    }));
}
async fn open(home: &Path) -> Menu {
    let mut menu = Menu::default();
    menu.open(home, Scope::Defaults);
    assert!(menu.changed().await.is_none());
    menu
}

#[test]
fn generated_controls_cover_missing_nested_fields_and_dynamic_keys() {
    let data = json!({"model_overrides":{"x/y":{}},"projects":{"C:/work":"trusted"},"mcp_servers":{"test":{}},"compaction":{"model_overrides":{"openai/x":{}}}});
    let fields = schema::fields(&data);
    let field = |name: &str| {
        fields
            .iter()
            .find(|f| f.path.join(".") == name)
            .expect("generated field")
    };
    assert_eq!(field("tool").spec["default"], "auto");
    assert!(!fields.iter().any(|f| f.path == ["preview_ignored_edits"]));
    assert!(matches!(field("auto_providers").kind, Kind::Providers));
    assert_eq!(field("auto_providers").spec["minItems"], 1);
    assert_eq!(field("auto_providers").spec["uniqueItems"], true);
    assert!(matches!(field("openai_model").kind, Kind::Text));
    assert!(matches!(field("compaction.enabled").kind, Kind::Choice(_)));
    assert!(matches!(field("projects.C:/work").kind, Kind::Choice(_)));
    assert!(matches!(
        field("model_overrides.x/y.pricing_per_token.input").kind,
        Kind::Number
    ));
    assert!(!field("model_overrides.x/y.reasoning_context").required);
    assert!(matches!(field("mcp_servers.test.headers").kind, Kind::Map));
    assert!(field("mcp_servers.test.args").parse("[42]").is_err());
    assert!(
        field("compaction.model_overrides.openai/x.threshold_tokens")
            .parse("0")
            .is_err()
    );
    assert!(field("peer_claim_wait_ms").parse("60001").is_err());
}

#[tokio::test]
async fn form_and_json_share_a_draft_and_preserve_unrelated_settings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let old = json!({"custom":{"x":42},"compaction":{"model_overrides":{"openai/x":{"threshold_tokens":null}}}});
    freehands::atomic(&home.join("config.json"), &old)?;
    let mut menu = open(home).await;
    let screen = render(&mut menu, 108, 24);
    assert!(screen.contains("config.json") && screen.contains("JSON · preview"));
    click(&mut menu, "theme");
    click(&mut menu, "dracula");
    click(&mut menu, "openai_model");
    menu.input(Event::Paste("new-id".into()));
    click(&mut menu, "Done");
    assert_eq!(freehands::config(home)?, old);
    press(&mut menu, Key::Tab);
    assert!(render(&mut menu, 60, 30).contains("new-id"));
    click(&mut menu, "Apply");
    assert_eq!(
        menu.changed().await.map(|a| a.appearance.theme),
        Some(Theme::Dracula)
    );
    assert!(!menu.active());
    let mut menu = open(home).await;
    let mut expected = old;
    expected["theme"] = json!("dracula");
    expected["openai_model"] = json!("new-id");
    assert_eq!(freehands::config(home)?, expected);
    click(&mut menu, "theme");
    press(&mut menu, Key::Esc);
    press(&mut menu, Key::Delete);
    click(&mut menu, "Cancel");
    assert!(!menu.active());
    assert_eq!(freehands::config(home)?, expected);
    Ok(())
}

#[tokio::test]
async fn invalid_text_and_external_changes_never_overwrite_disk() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut menu = open(home).await;
    press(&mut menu, Key::Tab);
    for draft in [
        "{",
        "[]",
        r#"{"tool":"other"}"#,
        r#"{"compaction":{"threshold_tokens":0}}"#,
        r#"{"pricing_per_token":{"input":-1,"cached_input":0,"output":0}}"#,
        r#"{"peer_claim_wait_ms":60001}"#,
        r#"{"model_retries":10001}"#,
        r#"{"model_retry_delay_ms":0}"#,
    ] {
        ctrl(&mut menu, 'a');
        menu.input(Event::Paste(draft.into()));
        ctrl(&mut menu, 's');
        assert!(menu.job.is_none(), "{draft}");
        assert!(!home.join("config.json").exists());
        if menu.page.as_ref().expect("open").focus != Focus::Json {
            press(&mut menu, Key::Tab);
        }
    }
    ctrl(&mut menu, 'a');
    menu.input(Event::Paste(r#"{"context_window":123456}"#.into()));
    press(&mut menu, Key::Tab);
    assert!(render(&mut menu, 72, 28).contains("123456"));
    freehands::configure(home, |v| v["theme"] = json!("paper"))?;
    ctrl(&mut menu, 's');
    assert!(menu.changed().await.is_none());
    assert!(render(&mut menu, 90, 24).contains("changed on disk"));
    assert_eq!(freehands::config(home)?, json!({"theme":"paper"}));
    Ok(())
}

#[tokio::test]
async fn resize_and_dynamic_map_edit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut menu = open(dir.path()).await;
    click(&mut menu, "model_overrides");
    menu.input(Event::Paste("foo/bar".into()));
    press(&mut menu, Key::Enter);
    press(&mut menu, Key::Down);
    press(&mut menu, Key::Enter);
    menu.input(Event::Paste("8000".into()));
    press(&mut menu, Key::Enter);
    for (w, h) in [(1, 1), (5, 4), (20, 9), (87, 25), (88, 10), (120, 36)] {
        render(&mut menu, w, h);
    }
    ctrl(&mut menu, 's');
    assert!(menu.changed().await.is_some());
    assert_eq!(
        freehands::config(dir.path())?,
        json!({"model_overrides":{"foo/bar":{"working_context_window":8000}}})
    );
    Ok(())
}

#[tokio::test]
async fn navigation_and_failed_edits_do_not_change_the_draft() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut menu = open(dir.path()).await;
    click(&mut menu, "tool");
    press(&mut menu, Key::Tab);
    press(&mut menu, Key::Tab);
    click(&mut menu, "threshold_tokens");
    menu.input(Event::Paste("invalid".into()));
    press(&mut menu, Key::Enter);
    press(&mut menu, Key::Esc);
    press(&mut menu, Key::Delete);
    assert_eq!(menu.page.as_ref().expect("open").data, json!({}));
    press(&mut menu, Key::Esc);
    assert!(!menu.active());
    Ok(())
}

#[tokio::test]
async fn code_defaults_apply_to_new_sessions_only() -> Result<()> {
    use crate::preferences::CodeOptions;
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    assert_eq!(
        CodeOptions::default().resolve(home, None).await?,
        (ToolMode::auto(), 4)
    );
    let bash = "bash".parse().expect("mode");
    assert_eq!(
        CodeOptions::default().resolve(home, Some(bash)).await?,
        (bash, 4)
    );
    let mut menu = open(home).await;
    click(&mut menu, "tool");
    click(&mut menu, "starlark");
    click(&mut menu, "parallel_reads");
    menu.input(Event::Paste("7".into()));
    press(&mut menu, Key::Enter);
    ctrl(&mut menu, 's');
    assert!(menu.changed().await.is_some());
    let options = CodeOptions::default();
    let (default, reads) = options.resolve(home, None).await?;
    assert_eq!((default.name(), reads), ("starlark", 7));
    let saved = "bash".parse().expect("mode");
    assert_eq!(options.resolve(home, Some(saved)).await?, (saved, 7));
    Ok(())
}

#[tokio::test]
async fn auto_checkboxes_preserve_order_trust_and_implicit_defaults() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut menu = open(dir.path()).await;
    menu.page
        .as_mut()
        .expect("menu")
        .plugins
        .push("custom".parse().expect("provider"));
    click(&mut menu, "auto_providers");
    let screen = render(&mut menu, 108, 34);
    assert!(
        screen.contains("[x] bash") && screen.contains("[ ] custom"),
        "{screen}"
    );
    click(&mut menu, "[ ] custom");
    press(&mut menu, Key::Esc);
    click(&mut menu, "auto_providers");
    press(&mut menu, Key::Enter);
    assert_eq!(menu.page.as_ref().expect("menu").data, json!({}));
    click(&mut menu, "auto_providers");
    click(&mut menu, "[x] bash");
    click(&mut menu, "Apply");
    assert!(menu.changed().await.is_some());
    let expected: Vec<_> = ToolMode::bundled().filter(|m| m.name() != "bash").collect();
    assert_eq!(
        freehands::config(dir.path())?["auto_providers"],
        json!(expected)
    );
    assert!(!menu.active());
    let mut menu = open(dir.path()).await;
    click(&mut menu, "auto_providers");
    press(&mut menu, Key::Delete);
    assert_eq!(menu.page.as_ref().expect("menu").data, json!({}));
    Ok(())
}

#[tokio::test]
async fn apply_checks_live_changes_before_writing_and_cancel_never_commits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let initial = json!({"auto_providers":["bash","starlark"]});
    freehands::atomic(&home.join("config.json"), &initial)?;
    let mut menu = Menu::default();
    for cancel in [true, false] {
        menu.open(home, Scope::Live);
        assert!(menu.changed().await.is_none());
        click(&mut menu, "auto_providers");
        click(&mut menu, "[x] bash");
        let screen = render(&mut menu, 40, 16);
        assert_eq!(screen.matches("Apply").count(), 1, "{screen}");
        assert!(
            screen.contains("Cancel") && screen.contains("Modified"),
            "{screen}"
        );
        click(&mut menu, "Apply");
        assert!(menu.active());
        assert_eq!(freehands::config(home)?, initial);
        if cancel {
            click(&mut menu, "Cancel");
            assert!(!menu.active());
            assert_eq!(freehands::config(home)?, initial);
        }
    }
    assert!(menu.changed().await.is_none());
    assert!(menu.changed().await.expect("applied").providers.is_some());
    assert!(!menu.active());
    assert_eq!(
        freehands::config(home)?,
        json!({"auto_providers":["starlark"]})
    );
    menu.open(home, Scope::Pinned);
    assert!(menu.changed().await.is_none());
    click(&mut menu, "auto_providers");
    click(&mut menu, "[ ] bash");
    assert!(render(&mut menu, 90, 26).contains("Launch override active"));
    ctrl(&mut menu, 's');
    let applied = menu.changed().await.unwrap_or_else(|| {
        panic!(
            "pinned save failed: {}",
            menu.page.as_ref().expect("open").message
        )
    });
    assert!(applied.providers.is_none());
    assert_eq!(
        freehands::config(home)?["auto_providers"],
        json!(["starlark", "bash"])
    );
    Ok(())
}

#[tokio::test]
async fn keyboard_does_not_allow_an_empty_auto_list() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let initial = json!({"auto_providers":["bash"]});
    freehands::atomic(&dir.path().join("config.json"), &initial)?;
    let mut menu = open(dir.path()).await;
    click(&mut menu, "auto_providers");
    click(&mut menu, "[x] bash");
    assert!(render(&mut menu, 108, 34).contains("Keep at least one provider"));
    press(&mut menu, Key::Down);
    press(&mut menu, Key::Char(' '));
    press(&mut menu, Key::Enter);
    let value = &menu.page.as_ref().expect("menu").data["auto_providers"];
    assert_eq!(value[0], "bash");
    assert_eq!(value.as_array().expect("list").len(), 2);
    Ok(())
}

#[tokio::test]
async fn mise_approval_is_explicit_and_failed_installs_keep_the_draft() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let source = home.join("code_modes/custom");
    std::fs::create_dir_all(&source)?;
    std::fs::write(
        source.join("plugin.toml"),
        "name='custom'\nprotocol=1\ncommand='{tool:bb}'\n",
    )?;
    std::fs::write(source.join("mise.toml"), "[tools]\n")?;
    assert!(
        !ToolMode::installed(home)
            .iter()
            .any(|m| m.name() == "custom")
    );
    let mut menu = open(home).await;
    click(&mut menu, "auto_providers");
    click(&mut menu, "[ ] custom · install with mise");
    click(&mut menu, "Apply");
    press(&mut menu, Key::Char('y')); // No approval before the question is visible.
    assert!(!menu.install.as_ref().is_some_and(Dialog::running));
    assert!(render(&mut menu, 24, 5).contains("Resize"));
    press(&mut menu, Key::Char('y'));
    assert!(!menu.install.as_ref().is_some_and(Dialog::running));
    let screen = render(&mut menu, 108, 34);
    assert!(screen.contains("Install custom via mise?") && screen.contains("Yes · Y"));
    ctrl(&mut menu, 's'); // no approval via the normal Apply shortcut
    press(&mut menu, Key::Enter); // default No
    assert!(!menu.install.as_ref().is_some_and(Dialog::running));
    ctrl(&mut menu, 's');
    click(&mut menu, "No · N");
    press(&mut menu, Key::Tab);
    ctrl(&mut menu, 'a');
    menu.input(Event::Paste(r#"{"tool":"custom"}"#.into()));
    ctrl(&mut menu, 's');
    click(&mut menu, "Yes · Y");
    let running = render(&mut menu, 108, 34);
    assert!(running.contains("Installing custom") && !running.contains("Apply"));
    click(&mut menu, "Cancel · Esc");
    assert!(!menu.install.as_ref().is_some_and(Dialog::running));
    assert!(render(&mut menu, 108, 34).contains("Installation canceled"));
    ctrl(&mut menu, 's');
    render(&mut menu, 108, 34);
    press(&mut menu, Key::Right);
    press(&mut menu, Key::Enter);
    assert!(menu.install.as_ref().is_some_and(Dialog::running));
    while menu.install.as_ref().is_some_and(Dialog::running) {
        assert!(menu.changed().await.is_none());
    }
    assert!(render(&mut menu, 108, 34).contains("Missing mise.lock"));
    click(&mut menu, "Back · Esc");
    assert_eq!(menu.page.as_ref().expect("draft").data["tool"], "custom");
    assert!(!home.join("config.json").exists());
    assert!(!home.join("code_modes/custom.toml").exists());
    Ok(())
}
