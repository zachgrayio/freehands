use super::*;

#[test]
fn layout_fits_and_right_aligns_cost() {
    let mut ui = sample();
    for w in [108, 80, 40] {
        let s = snapshot(&mut ui, w, 26);
        assert!(s.contains("╭─") && s.contains("╰─"));
        let row = s.lines().find(|l| l.contains("42%")).expect("usage row");
        assert!(row.ends_with(if w >= 60 { "$0.023   " } else { "$0.023 " }));
    }
}

#[test]
fn command_help_picker_and_multiline_input() {
    let mut ui = sample();
    ui.feed.command("/help");
    ui.feed.help();
    let s = snapshot(&mut ui, 80, 24);
    assert!(s.contains("▸ /help") && s.contains("Choose a model"));
    ui.prompt.set("/");
    ui.prompt.suggest();
    let s = snapshot(&mut ui, 80, 24);
    assert!(s.contains("Enter select") && s.contains("Show commands"));
    ui.prompt
        .set("A long line with enough words to wrap on the next row\nExplicit second line");
    let s = snapshot(&mut ui, 40, 20);
    assert!(s.contains("A long line") && s.contains("Explicit second line"));
}

#[test]
fn code_has_flat_theme_background_and_usage_warns() {
    let mut ui = sample();
    for theme in [Theme::Slate, Theme::Grove, Theme::Paper] {
        ui.theme = theme;
        let p = theme.palette();
        for (pct, expected) in [(0, p.accent), (65, p.warn), (85, p.error)] {
            ui.percent = pct;
            let mut t = Terminal::new(TestBackend::new(108, 30)).expect("test terminal");
            t.draw(|f| ui.render(f, None)).expect("draw ui");
            let cells = &t.backend().buffer().content;
            let code = cells
                .iter()
                .find(|c| c.symbol() == "{")
                .expect("code brace");
            assert_eq!(code.bg, p.base);
            assert_eq!(code.fg, p.code);
            let keyword = cells
                .windows(3)
                .find(|c| c[0].symbol() == "f" && c[1].symbol() == "n" && c[2].symbol() == " ")
                .expect("fn keyword");
            assert_ne!(keyword[0].fg, code.fg, "Rust keyword should be highlighted");
            assert_eq!(
                cells
                    .iter()
                    .find(|c| c.symbol() == "%")
                    .expect("usage percent")
                    .fg,
                expected
            );
        }
    }
}

#[test]
fn wheel_stays_anchored_during_streaming_and_follows_at_bottom() {
    use crate::ui::chat::prompt::Input;
    use crossterm::event::{Event, KeyModifiers, MouseEvent, MouseEventKind};
    let mut ui = Ui::default();
    ui.prompt.set("unfinished draft");
    for n in 1..=40 {
        ui.feed.line(format!("message {n:02}"))
    }
    let wheel = |ui: &mut Ui, kind| {
        let event = Event::Mouse(MouseEvent {
            kind,
            column: 10,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        let Input::Scroll(movement) = ui.prompt.input(event) else {
            panic!("wheel not handled")
        };
        ui.feed.scroll(movement);
    };
    let initial = snapshot(&mut ui, 80, 18);
    assert!(initial.contains("message 40"));
    wheel(&mut ui, MouseEventKind::ScrollUp);
    let before = snapshot(&mut ui, 80, 18);
    assert!(before.contains("message 37") && !before.contains("message 38"));
    ui.feed.line("message 41");
    assert_eq!(snapshot(&mut ui, 80, 18), before);
    wheel(&mut ui, MouseEventKind::ScrollDown);
    wheel(&mut ui, MouseEventKind::ScrollDown);
    ui.feed.line("message 42");
    let latest = snapshot(&mut ui, 80, 18);
    assert!(latest.contains("message 42") && latest.contains("unfinished draft"));
    assert!(!ui.feed.is_scrolled());
}

#[test]
fn paging_respects_wrapped_rows_and_resize() {
    use crate::ui::chat::feed::Scroll;
    let mut ui = Ui::default();
    ui.feed.line("first");
    ui.feed.line("some wrapped prose ".repeat(100));
    ui.feed.line("last");
    snapshot(&mut ui, 60, 20);
    ui.feed.scroll(Scroll::PageUp);
    let page = snapshot(&mut ui, 60, 20);
    assert!(page.contains("wrapped") && !page.contains("last"));
    ui.feed.scroll(Scroll::First);
    let start = snapshot(&mut ui, 40, 18);
    assert!(start.contains("first"));
    ui.feed.scroll(Scroll::PageUp);
    assert_eq!(snapshot(&mut ui, 40, 18), start);
    ui.feed.scroll(Scroll::Latest);
    assert!(snapshot(&mut ui, 40, 18).contains("last"));
}

#[test]
fn cached_scrollback_and_draft_reflow_match_a_fresh_layout() {
    use crate::ui::chat::feed::Scroll;
    let mut ui = Ui::default();
    let long = format!("{}tail", "long text ".repeat(1500));
    ui.feed.line(long.clone());
    ui.prompt.set("initial ");
    let original = snapshot(&mut ui, 60, 22);
    assert!(original.contains("tail"));
    assert_eq!(snapshot(&mut ui, 60, 22), original);
    ui.feed.scroll(Scroll::PageUp);
    assert!(!snapshot(&mut ui, 60, 22).contains("tail"));
    ui.feed.scroll(Scroll::Latest);
    ui.prompt
        .input(crossterm::event::Event::Paste("draft ".repeat(30)));
    let mut fresh = Ui::default();
    fresh.feed.line(long);
    fresh
        .prompt
        .set(&format!("initial {}", "draft ".repeat(30)));
    for width in [60, 36, 90] {
        assert_eq!(
            snapshot(&mut ui, width, 22),
            snapshot(&mut fresh, width, 22)
        );
    }
}

#[test]
fn composer_keeps_space_around_multiline_drafts_and_below_the_path() {
    let mut ui = sample();
    ui.prompt.set(
        "first
second",
    );
    for h in [16, 24, 32] {
        let screen = snapshot(&mut ui, 80, h);
        let rows: Vec<_> = screen.lines().collect();
        let top = rows
            .iter()
            .position(|row| row.contains("╭─"))
            .expect("composer top border");
        let bottom = rows
            .iter()
            .position(|row| row.contains("╰──"))
            .expect("composer bottom border");
        let padding = usize::from(h >= 24);
        assert!(rows[top + 1 + padding].contains("first"));
        assert!(rows[bottom - 1 - padding].contains("second"));
        if h >= 24 {
            assert!(rows[top - 2..top].iter().all(|line| line.trim().is_empty()));
        }
        assert!(rows[bottom + 1].contains("42%"));
        assert!(rows[bottom + 2].contains("~/projects/freehands"));
        assert!(rows[bottom + 3].trim().is_empty());
    }
}

#[test]
fn one_blank_row_before_users_even_after_disclosures() {
    let mut ui = Ui::default();
    ui.feed.tool("inspect", "ls");
    ui.feed.tool_result("inspect", "");
    ui.feed.user("first");
    ui.feed
        .diff("Changes", "M a +1 -0\n+abc\n".to_owned().into(), false);
    ui.feed.user("second");
    let screen = snapshot(&mut ui, 80, 36);
    let lines: Vec<_> = screen.lines().collect();
    for (label, previous) in [("first", "▸ Tasks (1)"), ("second", "╰")] {
        let i = lines
            .iter()
            .position(|l| l.contains(label))
            .expect("user message row");
        assert!(
            lines[i - 1].trim().is_empty() && lines[i - 2].contains(previous),
            "{screen}"
        );
    }
}
