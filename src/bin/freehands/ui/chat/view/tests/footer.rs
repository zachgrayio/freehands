use super::*;

#[test]
fn notebook_uses_the_same_short_search_column_as_chat() {
    let mut ui = sample();
    for _ in 0..2 {
        let screen = snapshot(&mut ui, 120, 30);
        assert!(screen.contains("F4 search  gpt-6.3-astra"));
        assert!(!screen.contains("Alt+↑ recall"));
        ui.toggle_notebook();
    }
}

#[test]
fn quit_hint_takes_priority_even_on_narrow_terminals() {
    let mut ui = sample();
    ui.prompt.quit_until = Some(tokio::time::Instant::now() + std::time::Duration::from_secs(3));
    for width in [32, 80] {
        assert!(snapshot(&mut ui, width, 24).contains(QUIT_HINT));
    }
    ui.prompt.stopping = Some("Build".into());
    assert!(snapshot(&mut ui, 80, 24).contains("Ctrl+C twice to quit · Stopping Build"));
    ui.prompt.quit_until = Some(tokio::time::Instant::now());
    assert!(!snapshot(&mut ui, 80, 24).contains(QUIT_HINT));
}

#[test]
fn cost_is_opt_in_and_does_not_move_the_meter_when_hidden() {
    let mut ui = Ui {
        window: 100,
        ..Ui::default()
    };
    ui.usage(32, None);
    let before = snapshot(&mut ui, 80, 24);
    ui.usage(32, Some(99.12));
    assert_eq!(snapshot(&mut ui, 80, 24), before);
    assert!(before.contains("32%"));
    ui.set_appearance(crate::ui::shared::theme::Appearance::from_config(
        &serde_json::json!({"show_cost":true}),
    ));
    assert!(snapshot(&mut ui, 80, 24).contains("32%  $99.120"));
}

#[test]
fn live_usage_can_fall_while_cost_increases() {
    let mut ui = sample();
    ui.window = 272_000;
    for (context, cost, expected) in [(260000, 0.1, "95%  $0.100"), (4300, 0.12, "1%  $0.120")] {
        ui.event(freehands::agent::Event::Usage {
            context,
            cost: Some(cost),
        });
        assert!(snapshot(&mut ui, 80, 24).contains(expected));
    }
}

#[test]
fn effort_circles_use_the_foreground_in_the_banner_and_footer() {
    for (level, circles) in [
        ("low", "•◦◦◦"),
        ("medium", "••◦◦"),
        ("high", "•••◦"),
        ("xhigh", "••••"),
    ] {
        let label = || ModelLabel::new("model", level);
        let mut ui = Ui {
            model: label(),
            ..Ui::default()
        };
        ui.feed.banner(label(), "/project", true);
        for theme in [Theme::Slate, Theme::Grove, Theme::Paper] {
            ui.theme = theme;
            let mut t = Terminal::new(TestBackend::new(100, 26)).expect("test terminal");
            t.draw(|f| ui.render(f, None)).expect("draw ui");
            let cells = &t.backend().buffer().content;
            // Match the whole meter, not the single connection dot.
            let mut meters = cells
                .windows(4)
                .filter(|group| group.iter().all(|cell| matches!(cell.symbol(), "•" | "◦")));
            for _ in 0..2 {
                let meter = meters.next().expect("effort meter");
                assert!(meter.iter().all(|c| c.fg == theme.palette().text));
            }
            let text: String = cells.iter().map(|c| c.symbol()).collect();
            assert_eq!(text.matches(&format!("model {circles} ")).count(), 2);
            assert!(!text.contains(level));
        }
    }
}

#[test]
fn context_mode_starts_under_the_usage_bar_independent_of_transport() {
    let mut ui = sample();
    for (api, label) in [
        (false, "self-managed context"),
        (true, "API-managed context"),
    ] {
        ui.api_context = api;
        ui.event(Update::FirstResponse(std::time::Duration::from_millis(45)));
        for width in [40, 80, 108] {
            let mut t = Terminal::new(TestBackend::new(width, 24)).expect("test terminal");
            t.draw(|f| ui.render(f, None)).expect("draw ui");
            let cells = &t.backend().buffer().content;
            let bar = cells
                .iter()
                .position(|c| c.symbol() == "━")
                .expect("usage bar");
            let brain = cells
                .iter()
                .position(|c| c.symbol() == "🧠")
                .expect("brain icon");
            let w = usize::from(width);
            assert_eq!(brain / w, bar / w + 1);
            assert_eq!(bar % w, usize::from(ui.context.label.x));
            let bottom: String = cells[brain / w * w..brain]
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(!bottom.contains("ws 45ms"));
            if width >= 80 {
                assert!(bottom.contains(label));
                assert!(bottom.ends_with(&format!("{label} ")));
                assert_eq!(
                    cells[bar..]
                        .iter()
                        .take_while(|c| c.symbol() == "━")
                        .count(),
                    20
                );
            } else {
                assert!(bottom.contains(if api { "API" } else { "self" }));
            }
        }
    }
}

#[test]
fn footer_keeps_the_project_and_usage_columns_during_commands() {
    let mut ui = sample();
    ui.project = r"D:\code\worktrees\freehands".into();
    for width in [60, 80, 90, 120, 144, 220] {
        let idle = snapshot(&mut ui, width, 24);
        ui.feed.tool("Build", "cargo test --offline");
        let busy = snapshot(&mut ui, width, 24);
        let mut rows = busy.lines().rev().skip(1);
        let bottom = rows.next().expect("project row");
        let top = rows.next().expect("usage row");
        assert_eq!(idle.lines().nth_back(1), Some(bottom));
        assert_eq!(idle.lines().nth_back(2), Some(top));
        assert!(top.contains("━ 42%  $0.023"));
        assert!(!bottom.contains("cargo") && bottom.contains("freehands"));
        assert_eq!(ui.context.area.x, ui.context.label.x);
        ui.feed.tool_result("Built", "");
    }
    let x = ui.context.area.x - 1;
    let y = ui.context.label.y;
    mouse(&mut ui, MouseEventKind::Down(Left), x, y);
    mouse(&mut ui, MouseEventKind::Up(Left), x, y);
    assert!(ui.context.dialog.is_none());
}

#[test]
fn context_marker_opens_editor_without_changing_the_full_scale_or_draft() {
    use crate::ui::chat::Input;
    let mut ui = sample();
    ui.prompt.set("keep my draft");
    ui.window = 1_050_000;
    ui.context.limits.default_budget = Some(250_000);
    ui.context.limits.price_break = Some(272_000);
    ui.context.limits.max_input = Some(922_000);
    ui.context.limits.limit = 922_000;
    ui.usage(250_000, Some(0.9));
    let screen = snapshot(&mut ui, 90, 23);
    let meter = screen
        .lines()
        .find(|s| s.contains("23%  $0.900"))
        .expect("meter");
    assert!(meter.contains("━━┃━━━━━━━"));
    click(&mut ui, &screen, "┃");
    let dialog = snapshot(&mut ui, 90, 23);
    for label in [
        "Context limits",
        "250,000 / 1,050,000",
        "272,000 input tokens",
        "Maximum input     922,000",
        "Working budget",
        "default · 250,000",
        "default · 922,000",
    ] {
        assert!(dialog.contains(label), "missing {label}");
    }
    for c in "215000".chars() {
        key(&mut ui, KeyCode::Char(c));
    }
    click(&mut ui, &dialog, "Auto compact");
    for c in "260000".chars() {
        key(&mut ui, KeyCode::Char(c));
    }
    let enter = || InputEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(ui.handle(enter(), false), Input::None));
    assert!(matches!(
        ui.input(enter()),
        Input::SaveContext(Some(215000), Some(260000))
    ));
    key(&mut ui, KeyCode::Esc);
    assert!(ui.context.dialog.is_none());
    assert_eq!(ui.prompt.area.lines()[0], "keep my draft");
    key(&mut ui, KeyCode::F(6));
    assert!(snapshot(&mut ui, 32, 10).contains("Resize"));
    assert!(matches!(ui.input(enter()), Input::None));
    key(&mut ui, KeyCode::Esc);
    ui.api_context = true;
    let screen = snapshot(&mut ui, 80, 20);
    assert!(!screen.contains('┃'));
    click(&mut ui, &screen, "API-managed");
    assert!(snapshot(&mut ui, 80, 20).contains("API handles compaction"));
}

#[test]
fn banner_mark_aligns_with_the_three_launch_lines() {
    let mut ui = sample();
    let wide = snapshot(&mut ui, 80, 26);
    for line in [
        "⣼⣿⠿⠿⢿⣿⡟⢠⣿⡟ ⣉⣉⣿  Freehands",
        "⣼⣿⣷⡖⢠⣿⣿⣶⣿⡟  ⣿⣉⣉  gpt-6.3-astra",
        "⣼⣿⠃ ⢠⣿⡟⢠⣿⡟        ~/projects/freehands",
    ] {
        assert!(wide.contains(line));
    }
    let narrow = snapshot(&mut ui, 36, 26);
    assert!(narrow.contains("Freehands"));
    assert!(!narrow.contains("⣼⣿"));
}

#[test]
fn main_checkout_shows_current_branch_even_before_first_commit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = git2::Repository::init(dir.path())?;
    let mut ui = Ui::default();
    for branch in ["trunk", "feat/test"] {
        repo.set_head(&format!("refs/heads/{branch}"))?;
        ui.show_workspace(dir.path());
        assert!(
            ui.project.ends_with(&format!(" · {branch}")),
            "{}",
            ui.project
        );
    }
    Ok(())
}

#[test]
fn warnings_only_appear_after_output_and_remain_outside_chat() {
    let mut ui = sample();
    let (tx, rx) = tokio::sync::watch::channel(Default::default());
    ui.warnings.log = rx;
    assert!(!snapshot(&mut ui, 80, 24).contains("F5 warnings"));
    tx.send_replace(
        format!("first\n{}\x1b[31mlast warning\x1b[0m", "line\n".repeat(30))
            .bytes()
            .collect(),
    );
    assert!(snapshot(&mut ui, 100, 24).contains("••◦◦  F5 warnings"));
    key(&mut ui, KeyCode::F(5));
    let screen = snapshot(&mut ui, 80, 24);
    assert!(screen.contains("last warning") && !screen.contains("[31m"));
    key(&mut ui, KeyCode::Home);
    let screen = snapshot(&mut ui, 80, 24);
    assert!(screen.contains("first"));
    mouse(&mut ui, MouseEventKind::Down(Left), 1, 1);
    mouse(&mut ui, MouseEventKind::Drag(Left), 5, 1);
    mouse(&mut ui, MouseEventKind::Up(Left), 5, 1);
    assert!(snapshot(&mut ui, 80, 24).contains("Copied to clipboard"));
    assert_eq!(ui.interaction.selection.clipboard, "first");
    click(&mut ui, &screen, "Submit Issue");
    assert_eq!(
        ui.warnings.opened,
        Some("https://github.com/zachgrayio/freehands/issues/new")
    );
    assert_eq!(ui.interaction.selection.clipboard, "first");
    click(&mut ui, &screen, "Copy to clipboard");
    assert_eq!(
        ui.interaction.selection.clipboard,
        format!("first\n{}last warning", "line\n".repeat(30))
    );
    let long = "a warning that wraps across several lines";
    tx.send_replace(long.bytes().collect());
    let narrow = snapshot(&mut ui, 24, 10);
    assert!(narrow.contains(" Copy ") && narrow.contains("Submit Issue"));
    ui.input(InputEvent::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    )));
    assert_eq!(ui.interaction.selection.clipboard, long);
    key(&mut ui, KeyCode::Esc);
    assert!(!snapshot(&mut ui, 80, 24).contains(long));
}

#[test]
fn code_mode_control_opens_choices_without_replacing_drafts() {
    let mut ui = sample();
    ui.composer.mode = "Auto · 1/2 ▾".into();
    ui.warnings.set_providers(&["bad: invalid worker".into()]);
    let screen = snapshot(&mut ui, 80, 24);
    assert!(screen.contains("F5 warnings"));
    click(&mut ui, &screen, "Auto · 1/2");
    assert!(ui.prompt.menu.iter().any(|s| s == "/code auto"));
    ui.prompt.set("keep this draft");
    let screen = snapshot(&mut ui, 40, 20);
    click(&mut ui, &screen, "Auto · 1/2");
    assert_eq!(ui.prompt.area.lines(), ["keep this draft"]);
    key(&mut ui, KeyCode::F(5));
    assert!(snapshot(&mut ui, 80, 24).contains("bad: invalid worker"));
    key(&mut ui, KeyCode::Esc);
    ui.warnings.set_providers(&[]);
    assert!(!snapshot(&mut ui, 80, 24).contains("F5 warnings"));
}

#[test]
fn auto_boot_and_code_menu_offer_only_missing_optional_workers() -> anyhow::Result<()> {
    use freehands::shell::ToolMode;
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut ui = Ui::default();
    (ui.prompt.code_modes, ui.prompt.pending_modes) = ToolMode::catalog(home, |_| {})?;
    ui.offer_optional_modes(home, "bash".parse().expect("mode"));
    assert!(!snapshot(&mut ui, 100, 24).contains("Optional code modes"));
    ui.offer_optional_modes(home, ToolMode::auto());
    let screen = snapshot(&mut ui, 100, 24);
    assert!(screen.contains("Optional code modes: babashka, nbb, python"));
    assert!(screen.contains("/settings"));
    ui.prompt.set("/code ");
    ui.prompt.suggest();
    for id in ["babashka", "nbb", "python"] {
        assert!(ui.prompt.menu.contains(&format!("/code {id}")));
        assert!(!ui.prompt.menu.contains(&format!("/code view {id}")));
    }
    // The complete menu can span more than one page.
    for id in ["babashka", "nbb", "python"] {
        let command = format!("/code {id}");
        ui.prompt.set(&command);
        ui.prompt.suggest();
        let screen = snapshot(&mut ui, 80, 24);
        assert!(
            screen
                .lines()
                .any(|row| row.contains(&command) && row.contains("Install via mise"))
        );
        let submit = ui.input(InputEvent::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )));
        assert!(matches!(submit, crate::ui::chat::Input::Submit(s) if s == command));
    }
    assert!(!home.join("code_modes").exists());
    assert!(!home.join("config.json").exists());

    // A user drop-in is still selectable but isn't advertised as shipped.
    let source = home.join("code_modes/babashka");
    std::fs::create_dir_all(&source)?;
    std::fs::write(
        source.join("plugin.toml"),
        "name='babashka'\nprotocol=1\ncommand='{tool:bb}'\n",
    )?;
    std::fs::write(source.join("mise.toml"), "[tools]\n")?;
    let mut ui = Ui::default();
    (ui.prompt.code_modes, ui.prompt.pending_modes) = ToolMode::catalog(home, |_| {})?;
    ui.offer_optional_modes(home, ToolMode::auto());
    let screen = snapshot(&mut ui, 100, 24);
    assert!(screen.contains("Optional code modes: nbb, python") && !screen.contains("babashka"));
    assert_eq!(
        ui.prompt
            .pending_provider("babashka")
            .expect("drop-in")
            .directory,
        source
    );
    Ok(())
}

#[test]
fn code_menu_promotes_newly_registered_modes_before_auto() -> anyhow::Result<()> {
    use freehands::shell::ToolMode;
    let home = tempfile::tempdir()?;
    let mut ui = Ui::default();
    let (installed, mut pending) = ToolMode::catalog(home.path(), |_| {})?;
    // Simulate a stale snapshot using an already registered bundled worker.
    let bash = "bash".parse::<ToolMode>().expect("mode");
    assert!(bash.registered());
    pending[0].mode = bash;
    ui.prompt.pending_modes = pending;
    ui.prompt.code_modes = installed.iter().copied().filter(|m| *m != bash).collect();
    ui.prompt.set("/code ");
    for _ in 0..2 {
        ui.prompt.suggest();
        let mut expected: Vec<_> = installed
            .iter()
            .map(|m| format!("/code {}", m.name()))
            .collect();
        expected.extend([
            "/code auto".into(),
            "/code nbb".into(),
            "/code python".into(),
        ]);
        assert_eq!(ui.prompt.menu, expected);
    }
    Ok(())
}
