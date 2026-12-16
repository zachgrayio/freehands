use super::*;
use crate::ui::Theme;
use ratatui::backend::TestBackend;

fn snapshot(ui: &mut Ui, width: u16, height: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
    t.draw(|f| ui.render(f, None)).unwrap();
    let frame = t.backend().buffer();
    let text = frame
        .content
        .chunks(width as usize)
        .map(|line| line.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    println!("{text}");
    text
}
fn sample() -> Ui {
    let mut ui = Ui {
        footer: "$0.023".into(),
        percent: 42,
        project: "~/projects/freehand".into(),
        route: "gpt-6.3-astra · medium".into(),
        ..Ui::default()
    };
    ui.prompt.set("");
    ui.feed.banner(&ui.route, "~/projects/freehand", true);
    ui.feed.user("List files");
    ui.feed.tool("List project files", "ls");
    ui.feed
        .tool_result("List project files · exit 0 · 0.1s", "Cargo.toml");
    ui.feed
        .markdown("Found `Cargo.toml` and **src**.\n\n```rust\nfn main() {}\n```");
    ui.feed.line("╰─ ✓ Worked for 1s");
    ui
}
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
fn layout_fits_and_right_aligns_cost() {
    let mut ui = sample();
    for w in [108, 80, 40] {
        let s = snapshot(&mut ui, w, 26);
        assert!(s.contains("╭─") && s.contains("╰─"));
        let row = s.lines().find(|l| l.contains("42%")).unwrap();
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
            let mut t = Terminal::new(TestBackend::new(108, 30)).unwrap();
            t.draw(|f| ui.render(f, None)).unwrap();
            let cells = &t.backend().buffer().content;
            let code = cells.iter().find(|c| c.symbol() == "{").unwrap();
            assert_eq!(code.bg, p.base);
            assert_eq!(code.fg, p.code);
            let keyword = cells
                .windows(3)
                .find(|c| c[0].symbol() == "f" && c[1].symbol() == "n" && c[2].symbol() == " ")
                .unwrap();
            assert_ne!(keyword[0].fg, code.fg, "Rust keyword should be highlighted");
            assert_eq!(
                cells.iter().find(|c| c.symbol() == "%").unwrap().fg,
                expected
            );
        }
    }
}

#[test]
fn wheel_stays_anchored_during_streaming_and_follows_at_bottom() {
    use crate::ui::prompt::Input;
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
    use crate::ui::feed::Scroll;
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
    use crate::ui::feed::Scroll;
    let mut ui = Ui::default();
    let long = "long text ".repeat(1500) + "tail";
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

use crossterm::event::{
    Event as InputEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton::Left, MouseEvent,
    MouseEventKind,
};
use freehand::agent::Event as Update;

fn mouse(ui: &mut Ui, kind: MouseEventKind, column: u16, row: u16) {
    ui.input(InputEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }));
}
fn click(ui: &mut Ui, screen: &str, label: &str) {
    let (y, row) = screen
        .lines()
        .enumerate()
        .find(|(_, row)| row.contains(label))
        .unwrap();
    let x = row.split_once(label).unwrap().0.chars().count() as u16;
    mouse(ui, MouseEventKind::Down(Left), x, y as u16);
    mouse(ui, MouseEventKind::Up(Left), x, y as u16);
}
fn key(ui: &mut Ui, code: KeyCode) {
    ui.input(InputEvent::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

#[test]
fn click_live_bash_row_and_keep_it_open_as_the_result_arrives() {
    let mut ui = Ui::default();
    ui.feed.user("inspect");
    ui.event(Update::Tool {
        title: "Inspect repo".into(),
        command: "echo hello".into(),
    });
    let before = snapshot(&mut ui, 80, 20);
    assert!(before.contains("▸ Bash  Inspect repo") && !before.contains("echo hello"));
    click(&mut ui, &before, "▸ Bash");
    assert!(snapshot(&mut ui, 80, 20).contains("$ echo hello"));
    ui.event(Update::ToolResult {
        summary: "Inspect repo · exit 0".into(),
        output: "\x1b]52;c;secret\x07hello\nlast line".into(),
    });
    ui.event(Update::Tool {
        title: "Second".into(),
        command: "pwd".into(),
    });
    let after = snapshot(&mut ui, 80, 20);
    assert!(after.contains("last line") && after.contains("▸ Bash  Second"));
    assert!(!after.contains("secret") && !after.contains("pwd"));
    click(&mut ui, &after, "▾ Bash");
    let closed = snapshot(&mut ui, 80, 20);
    assert!(!closed.contains("last line") && closed.contains("exit 0"));
}

#[test]
fn diff_links_survive_reflow_and_scrolling_to_the_last_line() {
    use crate::ui::feed::Scroll;
    let mut ui = Ui::default();
    let patch =
        "M src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n".to_owned() + &" context\n".repeat(100) + "+end";
    ui.feed.diff("Edited", patch.into(), false);
    let before = snapshot(&mut ui, 80, 20);
    assert!(before.contains("-old") && !before.contains("+new"));
    click(&mut ui, &before, "Expand");
    assert!(snapshot(&mut ui, 80, 20).contains("+new"));
    ui.feed.scroll(Scroll::Latest);
    let end = snapshot(&mut ui, 40, 15);
    assert!(end.contains("+end"));
    click(&mut ui, &end, "Collapse");
    assert_eq!(snapshot(&mut ui, 80, 20), before);
}

#[test]
fn picker_copies_whole_streamed_markdown_and_skips_non_messages() {
    let mut ui = Ui::default();
    ui.feed.user("original question");
    ui.feed.note("working");
    ui.event(Update::Text("**Answer**\n\n".into()));
    ui.event(Update::Text("```rust\nfn main() {}\n```\n".into()));
    ui.feed.end_response();
    ui.feed.command("/help");
    ui.feed.line("status\n".repeat(30));
    ui.start_copy();
    let selected = snapshot(&mut ui, 60, 18);
    assert!(
        selected.contains("Answer")
            && selected.contains("Enter copy")
            && selected.matches('╭').count() == 2
    );
    key(&mut ui, KeyCode::Up);
    assert_eq!(ui.feed.selected(), Some("original question"));
    assert!(snapshot(&mut ui, 40, 14).contains("original question"));
    key(&mut ui, KeyCode::Down);
    key(&mut ui, KeyCode::Enter);
    assert_eq!(
        ui.interaction.clipboard,
        "**Answer**\n\n```rust\nfn main() {}\n```\n"
    );
    assert!(ui.feed.selected().is_none());
    ui.start_copy();
    key(&mut ui, KeyCode::Esc);
    assert!(ui.feed.selected().is_none());
}

#[test]
fn drag_copies_rendered_text_backwards_including_wide_characters() {
    let mut ui = Ui::default();
    ui.feed.line("alpha界beta");
    let s = snapshot(&mut ui, 40, 18);
    let x = s.find("alpha").unwrap() as u16;
    mouse(&mut ui, MouseEventKind::Down(Left), x + 7, 0);
    mouse(&mut ui, MouseEventKind::Drag(Left), x + 3, 0);
    let mut t = Terminal::new(TestBackend::new(40, 18)).unwrap();
    t.draw(|f| ui.render(f, None)).unwrap();
    assert_eq!(
        t.backend().buffer()[(x + 3, 0)].bg,
        ui.theme.palette().accent
    );
    mouse(&mut ui, MouseEventKind::Up(Left), x + 3, 0);
    assert!(snapshot(&mut ui, 40, 18).contains("Copied to clipboard"));
    assert_eq!(ui.interaction.clipboard, "ha界b");
}

#[test]
fn badge_reports_measured_stats_and_resets_on_next_request() {
    use std::time::Duration;
    let mut ui = sample();
    ui.plan = true;
    ui.event(Update::Waiting);
    let idle = snapshot(&mut ui, 80, 24);
    assert!(
        idle.lines().last().unwrap().contains("~/projects/freehand") && idle.contains("● http2")
    );
    ui.event(Update::FirstResponse(Duration::from_millis(45)));
    ui.event(Update::Response {
        elapsed: Duration::from_millis(1420),
        ttft: Some(0.125),
        bytes: 1234,
    });
    let ready = snapshot(&mut ui, 80, 24);
    click(&mut ui, &ready, "http2 45ms");
    let stats = snapshot(&mut ui, 80, 24);
    for label in [
        "HTTP headers  45ms",
        "TTFT  125ms",
        "Response  1420ms",
        "Request  1234 bytes",
    ] {
        assert!(stats.contains(label))
    }
    key(&mut ui, KeyCode::Esc);
    ui.event(Update::Waiting);
    assert_eq!(snapshot(&mut ui, 80, 24), idle);
}

#[test]
fn f3_filters_whole_messages_without_submitting_or_editing_the_draft() {
    let mut ui = sample();
    ui.feed.user("Cargo build\nsecond line");
    ui.prompt.set("/mo");
    ui.prompt.suggest();
    let original = snapshot(&mut ui, 100, 38);
    key(&mut ui, KeyCode::F(3));
    let all = snapshot(&mut ui, 100, 38);
    assert!(all.contains("3 messages") && all.contains("Filter messages"));
    assert!(!all.contains("List project files") && !all.contains("Worked for"));
    ui.input(InputEvent::Paste("cARGO".into()));
    let both = snapshot(&mut ui, 100, 38);
    assert!(both.contains("2 messages") && both.contains("second line"));
    assert!(!both.contains("List files") && both.contains("fn main"));
    key(&mut ui, KeyCode::Char('.'));
    let one = snapshot(&mut ui, 100, 38);
    assert!(one.contains("1 message") && !one.contains("second line"));
    key(&mut ui, KeyCode::Char('*'));
    assert!(snapshot(&mut ui, 100, 38).contains("No matches"));
    key(&mut ui, KeyCode::Backspace);
    key(&mut ui, KeyCode::Backspace);
    key(&mut ui, KeyCode::Enter);
    assert_eq!(snapshot(&mut ui, 100, 38), both);
    key(&mut ui, KeyCode::Esc);
    assert_eq!(snapshot(&mut ui, 100, 38), original);
}

#[test]
fn search_highlights_repeated_matches_across_styles_and_wide_glyphs() {
    let mut ui = Ui::default();
    ui.feed.markdown("x **猫**É `猫é` y");
    key(&mut ui, KeyCode::F(3));
    ui.input(InputEvent::Paste("\x1b[31m猫é".into()));
    let mut t = Terminal::new(TestBackend::new(70, 20)).unwrap();
    let p = ui.theme.palette();
    t.draw(|f| ui.render(f, None)).unwrap();
    let marked = t
        .backend()
        .buffer()
        .content
        .iter()
        .filter(|c| c.bg == p.warn)
        .map(|c| c.symbol())
        .collect::<String>();
    assert_eq!(marked, "猫É猫é");
    key(&mut ui, KeyCode::F(3));
    t.draw(|f| ui.render(f, None)).unwrap();
    assert!(t.backend().buffer().content.iter().all(|c| c.bg != p.warn));
}

#[test]
fn search_updates_only_as_streamed_messages_become_visible() {
    let mut ui = Ui::default();
    ui.event(Update::Text("Intro\n\n".into()));
    key(&mut ui, KeyCode::F(3));
    ui.input(InputEvent::Paste("test".into()));
    assert!(snapshot(&mut ui, 78, 22).contains("No matches"));
    ui.event(Update::Text("**Test** code\n\n".into()));
    let result = snapshot(&mut ui, 78, 22);
    assert!(result.contains("Intro") && result.contains("1 message"));
    ui.event(Update::Text("Conclusion\n\n".into()));
    ui.feed.end_response();
    ui.feed.user("unrelated");
    ui.feed.markdown("latest test");
    let result = snapshot(&mut ui, 78, 22);
    assert!(result.contains("2 messages") && result.contains("Conclusion"));
    assert!(!result.contains("unrelated") && result.contains("latest test"));
}

#[test]
fn filtered_scroll_uses_wrapped_heights_and_restores_the_previous_view() {
    use crate::ui::feed::Scroll;
    let mut ui = Ui::default();
    for i in 0..30 {
        ui.feed.user(&format!("keep {i:02} {}", "wrap ".repeat(10)));
        ui.feed.markdown("omit");
    }
    ui.prompt.set("a draft\nwith two lines");
    snapshot(&mut ui, 45, 19);
    ui.feed.scroll(Scroll::PageUp);
    let original = snapshot(&mut ui, 45, 19);
    key(&mut ui, KeyCode::F(3));
    ui.input(InputEvent::Paste("keep".into()));
    let latest = snapshot(&mut ui, 45, 19);
    assert!(latest.contains("keep 29") && !latest.contains("omit"));
    ui.feed.scroll(Scroll::First);
    let first = snapshot(&mut ui, 25, 19);
    assert!(first.contains("keep 00") && !first.contains("omit"));
    ui.feed.scroll(Scroll::PageDown);
    let second = snapshot(&mut ui, 25, 19);
    assert!(!second.contains("keep 00") && !second.contains("omit"));
    ui.feed.scroll(Scroll::Latest);
    assert_eq!(snapshot(&mut ui, 45, 19), latest);
    key(&mut ui, KeyCode::Esc);
    assert_eq!(snapshot(&mut ui, 45, 19), original);
}

#[test]
fn context_mode_is_next_to_the_bar_independent_of_transport() {
    let mut ui = sample();
    for (api, label) in [
        (false, "self-managed context"),
        (true, "API-managed context"),
    ] {
        ui.api_context = api;
        let s = snapshot(&mut ui, 80, 24);
        let row = s.lines().find(|l| l.contains("42%")).unwrap();
        assert!(row.contains('🧠') && row.contains(&format!("{label} ━")));
        assert!(!row.contains("medium ·"));
        assert!(s.contains("ws"));
    }
}

#[test]
fn highlights_follow_wrapped_words_and_leave_cached_scroll_cells_clean() {
    let mut ui = Ui::default();
    ui.feed.user(&("context ".repeat(800) + "LongUniqueNeedle"));
    let mut t = Terminal::new(TestBackend::new(15, 14)).unwrap();
    let p = ui.theme.palette();
    let mut highlights = |ui: &mut Ui| {
        t.draw(|f| ui.render(f, None)).unwrap();
        t.backend()
            .buffer()
            .content
            .iter()
            .filter(|c| c.bg == p.warn)
            .map(|c| c.symbol())
            .collect::<String>()
    };
    assert_eq!(highlights(&mut ui), "");
    key(&mut ui, KeyCode::F(3));
    ui.input(InputEvent::Paste("uniqueneedle".into()));
    assert_eq!(highlights(&mut ui), "UniqueNeedle");
    key(&mut ui, KeyCode::Esc);
    assert_eq!(highlights(&mut ui), "");
}
