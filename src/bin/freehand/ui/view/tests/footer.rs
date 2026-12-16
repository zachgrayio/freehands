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
        ui.event(freehand::agent::Event::Usage {
            context,
            cost: Some(cost),
        });
        assert!(snapshot(&mut ui, 80, 24).contains(expected));
    }
}

#[test]
fn effort_circles_use_the_foreground_in_the_banner_and_footer() {
    for (level, circles) in [
        ("low", "●○○○"),
        ("medium", "●●○○"),
        ("high", "●●●○"),
        ("xhigh", "●●●●"),
    ] {
        let label = || ModelLabel::new("model", level);
        let mut ui = Ui {
            model: label(),
            ..Ui::default()
        };
        ui.feed.banner(label(), "/project", true);
        for theme in [Theme::Slate, Theme::Grove, Theme::Paper] {
            ui.theme = theme;
            let mut t = Terminal::new(TestBackend::new(100, 26)).unwrap();
            t.draw(|f| ui.render(f, None)).unwrap();
            let cells = &t.backend().buffer().content;
            // Match the whole meter, not the single connection dot.
            let mut meters = cells
                .windows(4)
                .filter(|group| group.iter().all(|cell| matches!(cell.symbol(), "●" | "○")));
            for _ in 0..2 {
                let meter = meters.next().unwrap();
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
            let mut t = Terminal::new(TestBackend::new(width, 24)).unwrap();
            t.draw(|f| ui.render(f, None)).unwrap();
            let cells = &t.backend().buffer().content;
            let bar = cells.iter().position(|c| c.symbol() == "━").unwrap();
            let brain = cells.iter().position(|c| c.symbol() == "🧠").unwrap();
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
                assert_eq!(bar % w, bottom.find(label).unwrap());
            } else {
                assert!(bottom.contains(if api { "API" } else { "self" }));
            }
        }
    }
}

#[test]
fn footer_aligns_resource_bars_over_the_yellow_command() {
    let mut ui = sample();
    let idle = snapshot(&mut ui, 144, 24);
    assert!(
        idle.lines()
            .nth_back(2)
            .unwrap()
            .trim_start()
            .starts_with("F3 search  gpt-6.3-astra")
    );
    assert!(
        idle.lines()
            .nth_back(1)
            .unwrap()
            .trim_start()
            .starts_with("? keys     ~/projects/freehand")
    );
    assert!(!idle.contains("CPU") && !idle.contains("● cargo"));
    ui.running = Some(freehand::shell::Running {
        command: "]52;c;secretcargo test --offline --locked --all-targets".into(),
        cpu: Some(25.0),
        ram: Some(12.5),
        finished: false,
    });
    let mut t = Terminal::new(TestBackend::new(144, 24)).unwrap();
    t.draw(|f| ui.render(f, None)).unwrap();
    let frame = t.backend().buffer();
    let mut rows = frame.content.chunks(144).rev().skip(1);
    let lower = rows.next().unwrap();
    let upper = rows.next().unwrap();
    let cpu = upper.iter().position(|c| c.symbol() == "C").unwrap();
    let ram = upper.iter().position(|c| c.symbol() == "R").unwrap();
    let dot = lower.iter().position(|c| c.symbol() == "●").unwrap();
    assert_eq!(cpu, dot);
    assert_eq!(ram, cpu + 41);
    let p = ui.theme.palette();
    for (start, used, color) in [(cpu, 7, p.warn), (ram, 4, p.good)] {
        assert!(
            upper[start + 4..start + 4 + used]
                .iter()
                .all(|c| c.symbol() == "━" && c.fg == color)
        );
        assert_eq!(upper[start + 4 + used].fg, p.edge);
    }
    let bottom: String = lower.iter().map(|c| c.symbol()).collect();
    assert!(
        bottom.contains("~/projects/freehand  ● cargo test --offline --locked --all-targets"),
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
    ui.running.as_mut().unwrap().finished = true;
    t.draw(|f| ui.render(f, None)).unwrap();
    let after = t.backend().buffer();
    assert!(
        before
            .content
            .iter()
            .zip(&after.content)
            .all(|(a, b)| a.symbol() == b.symbol())
    );
    for x in [cpu, cpu + 4, ram, ram + 4, ram + 38] {
        assert_eq!(after[(x as u16, 21)].fg, p.muted);
    }
    for x in [dot, dot + 2] {
        assert_eq!(after[(x as u16, 22)].fg, p.muted);
    }
}

#[test]
fn footer_fits_command_and_usage_on_smaller_terminals() {
    let mut ui = sample();
    ui.project = r"D:\code\repos\freehand_rust".into();
    ui.running = Some(freehand::shell::Running {
        command: "cargo test --offline --locked --all-targets".into(),
        cpu: Some(25.0),
        ram: Some(12.5),
        finished: false,
    });
    for width in [60, 80, 90, 100, 120, 144] {
        let frame = snapshot(&mut ui, width, 24);
        let top = frame.lines().nth_back(2).unwrap();
        let bottom = frame.lines().nth_back(1).unwrap();
        assert!(
            top.contains("F3 search") && bottom.contains("? keys") && top.contains("42%  $0.023")
        );
        if width < 90 {
            assert!(!top.contains("CPU") && !top.contains("RAM") && !bottom.contains("● cargo"));
            continue;
        }
        assert!(top.contains("CPU ━") && top.contains("RAM ━"));
        let (path, command) = bottom.split_once('●').unwrap();
        assert_eq!(path.contains('…'), width < 120);
        assert_eq!(command.contains('…'), width < 120);
        assert!(
            bottom.contains("freehand_rust  ● cargo") && bottom.contains("self-managed context 🧠")
        );
        assert_eq!(
            unicode_width::UnicodeWidthStr::width(top.split_once("CPU").unwrap().0),
            unicode_width::UnicodeWidthStr::width(path)
        );
    }
}
