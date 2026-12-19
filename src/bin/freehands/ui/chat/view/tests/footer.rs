use super::*;

#[test]
fn quit_hint_takes_priority_even_on_narrow_terminals() {
    let mut ui = sample();
    ui.prompt.quit_until = Some(tokio::time::Instant::now() + std::time::Duration::from_secs(3));
    for width in [32, 80] {
        assert!(snapshot(&mut ui, width, 24).contains(QUIT_HINT));
    }
    ui.prompt.quit_until = Some(tokio::time::Instant::now());
    assert!(!snapshot(&mut ui, 80, 24).contains(QUIT_HINT));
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
fn context_mode_ends_at_the_right_edge_independent_of_transport() {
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
            assert_eq!(brain % w + 2, w - if w >= 60 { 3 } else { 1 });
            let bottom: String = cells[brain / w * w..brain]
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(!bottom.contains("ws 45ms"));
            if width >= 80 {
                assert!(bottom.contains(label));
                assert!(bar % w < bottom.find(label).expect("context mode label"));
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
fn footer_caps_resource_bars_above_the_yellow_command() {
    let mut ui = sample();
    let idle = snapshot(&mut ui, 144, 24);
    assert!(
        idle.lines()
            .nth_back(2)
            .expect("upper footer row")
            .trim_start()
            .starts_with("F4 search  gpt-6.3-astra")
    );
    assert!(
        idle.lines()
            .nth_back(1)
            .expect("lower footer row")
            .trim_start()
            .starts_with("? keys     ~/projects/freehands")
    );
    assert!(!idle.contains("CPU") && !idle.contains("• cargo"));
    ui.running = Some(freehands::shell::Running::new(
        "\x1b]52;c;secret\x07cargo test --offline --locked --all-targets".into(),
        Some(25.0),
        Some(12.5),
        false,
    ));
    let mut t = Terminal::new(TestBackend::new(144, 24)).expect("test terminal");
    t.draw(|f| ui.render(f, None)).expect("draw ui");
    let frame = t.backend().buffer();
    let mut rows = frame.content.chunks(144).rev().skip(1);
    let lower = rows.next().expect("lower footer row");
    let upper = rows.next().expect("upper footer row");
    let cpu = upper
        .iter()
        .position(|c| c.symbol() == "C")
        .expect("CPU label");
    let ram = upper
        .iter()
        .position(|c| c.symbol() == "R")
        .expect("RAM label");
    let dot = lower
        .iter()
        .position(|c| c.symbol() == "•")
        .expect("running indicator");
    assert_eq!(cpu, dot);
    assert_eq!(ram, cpu + 32);
    let p = ui.theme.palette();
    for (start, used, color) in [(cpu, 5, p.warn), (ram, 3, p.good)] {
        assert!(
            upper[start + 4..start + 4 + used]
                .iter()
                .all(|c| c.symbol() == "━" && c.fg == color)
        );
        assert_eq!(upper[start + 4 + used].fg, p.edge);
    }
    let bottom: String = lower.iter().map(|c| c.symbol()).collect();
    assert!(
        bottom.contains("~/projects/freehands  • cargo test --offline --locked --all-targets"),
        "{bottom}"
    );
    assert!(!bottom.contains("secret"));
    assert!(
        lower[dot..dot + 32]
            .iter()
            .filter(|c| c.symbol() != " ")
            .all(|c| c.fg == p.warn)
    );
    let top: String = upper.iter().map(|c| c.symbol()).collect();
    assert!(top.contains("25.0%") && top.contains("12.5%"));
    let before = frame.clone();
    ui.running.as_mut().expect("running command").finished = true;
    t.draw(|f| ui.render(f, None)).expect("draw ui");
    let after = t.backend().buffer();
    assert!(
        before
            .content
            .iter()
            .zip(&after.content)
            .all(|(a, b)| a.symbol() == b.symbol())
    );
    for x in [cpu, cpu + 4, ram, ram + 4, ram + 29] {
        assert_eq!(after[(x as u16, 21)].fg, p.muted);
    }
    for x in [dot, dot + 2] {
        assert_eq!(after[(x as u16, 22)].fg, p.muted);
    }
}

#[test]
fn footer_fits_command_and_usage_on_smaller_terminals() {
    let mut ui = sample();
    ui.project = r"D:\code\worktrees\freehands".into();
    ui.running = Some(freehands::shell::Running::new(
        "cargo test --offline --locked --all-targets".into(),
        Some(25.0),
        Some(12.5),
        false,
    ));
    let mut previous = 0;
    for width in [60, 80, 90, 100, 110, 120, 144, 220] {
        let frame = snapshot(&mut ui, width, 24);
        let top = frame.lines().nth_back(2).expect("upper footer row");
        let bottom = frame.lines().nth_back(1).expect("lower footer row");
        assert!(
            top.contains("F4 search") && bottom.contains("? keys") && top.contains("42%  $0.023"),
            "{frame}"
        );
        if width < 90 {
            assert!(!top.contains("CPU") && !top.contains("RAM"));
        } else {
            use unicode_width::UnicodeWidthStr;
            assert_eq!(
                top.split_once("CPU").expect("CPU label").0.width(),
                bottom.split_once('•').expect("command marker").0.width(),
                "{frame}"
            );
            let tracks: Vec<_> = top
                .split(|c| c != '━')
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().count())
                .collect();
            assert_eq!(tracks.len(), 3, "{top}");
            assert_eq!(tracks[0], tracks[1]);
            assert!(tracks[0] >= previous && tracks[0] <= 20);
            assert!(tracks[2] <= 20);
            if width >= 144 {
                assert_eq!(tracks, [20, 20, 20]);
            }
            previous = tracks[0];
        }
        if width >= 80 {
            assert!(bottom.contains("freehands  • cargo"), "{bottom}");
            assert!(bottom.contains("self-managed context 🧠"));
            if width < 120 {
                assert!(bottom.contains("…  self-managed context"), "{bottom}");
            } else {
                assert!(bottom.contains("--all-targets"), "{bottom}");
            }
        }
    }
    ui.running.as_mut().expect("running command").command = "x".repeat(300);
    let screen = snapshot(&mut ui, 220, 24);
    let bottom = screen.lines().nth_back(1).expect("lower footer row");
    assert!(bottom.contains("xxx…  self-managed context"));
    let x = ui.context.area.x;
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
