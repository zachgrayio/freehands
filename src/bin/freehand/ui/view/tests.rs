use super::*;
use crate::ui::{ModelLabel, Theme};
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
        model: ModelLabel::new("gpt-6.3-astra", "medium"),
        ..Ui::default()
    };
    ui.prompt.set("");
    ui.feed.banner(
        ModelLabel::new("gpt-6.3-astra", "medium"),
        "~/projects/freehand",
        true,
    );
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
    let mut rows = before
        .lines()
        .skip_while(|line| !line.contains("Inspect repo"));
    let description = rows.next().unwrap();
    let call = rows.next().unwrap();
    assert!(call.contains("▸ echo hello"));
    assert!(call.find('▸').unwrap() > description.find("Inspect repo").unwrap());
    assert!(!before.contains("$ echo hello"));
    click(&mut ui, &before, "▸ echo hello");
    let running = snapshot(&mut ui, 80, 20);
    assert_eq!(running.matches("echo hello").count(), 1);
    assert!(!running.contains("Command") && !running.contains("Show all"));
    assert!(
        running
            .lines()
            .skip_while(|l| !l.contains("▾ echo hello"))
            .nth(1)
            .unwrap()
            .contains("Output · running")
    );
    ui.event(Update::ToolResult {
        summary: "Inspect repo · exit 0".into(),
        output: "\x1b]52;c;secret\x07hello\nlast line".into(),
    });
    ui.event(Update::Tool {
        title: "Second".into(),
        command: "pwd".into(),
    });
    let after = snapshot(&mut ui, 80, 20);
    assert!(after.contains("last line") && after.contains("▸ pwd"));
    assert!(after.contains("Second") && !after.contains("secret"));
    click(&mut ui, &after, "▾ echo hello");
    let closed = snapshot(&mut ui, 80, 20);
    assert!(!closed.contains("last line") && closed.contains("exit 0"));
}

#[test]
fn command_expands_in_place_independently_of_three_row_output() {
    use crate::ui::feed::Scroll;
    let mut ui = Ui::default();
    ui.feed.tool(
        "List project files",
        "ls\necho 1\necho 2\necho 3\necho done",
    );
    let closed = snapshot(&mut ui, 80, 24);
    assert!(closed.contains("▸ ls…") && !closed.contains("echo 1"));
    click(&mut ui, &closed, "▸ ls…");
    let running = snapshot(&mut ui, 80, 24);
    assert!(!running.contains("Command") && running.contains("Output · running"));
    assert!(running.contains("+4 lines · Show all") && !running.contains("echo 1"));
    click(&mut ui, &running, "+4 lines");
    ui.feed.tool_result(
        "List project files · exit 0 · 0.2s",
        &("first\nsecond\nthird\n".to_owned() + &"more\n".repeat(100) + "last"),
    );
    let preview = snapshot(&mut ui, 80, 24);
    assert!(preview.contains("echo done") && preview.contains("third"));
    assert_eq!(preview.matches("▾ ls").count(), 1);
    assert!(!preview.contains("ls…") && !preview.contains("$ ls"));
    assert!(!preview.contains("more") && !preview.contains("last"));
    assert!(preview.contains("+101 lines · Show all"));
    click(&mut ui, &preview, "+101 lines");
    let opened = snapshot(&mut ui, 80, 24);
    assert!(opened.contains("Output") && opened.contains("more"));
    ui.feed.scroll(Scroll::Latest);
    let end = snapshot(&mut ui, 48, 20);
    assert!(end.contains("last"));
    click(&mut ui, &end, "Collapse");
    assert_eq!(snapshot(&mut ui, 80, 24), preview);
    click(&mut ui, &preview, "▾ ls");
    let closed = snapshot(&mut ui, 80, 24);
    click(&mut ui, &closed, "▸ ls…");
    let reset = snapshot(&mut ui, 80, 24);
    assert!(reset.contains("+4 lines") && reset.contains("+101 lines"));
}

#[test]
fn clipped_command_link_tracks_width_and_does_not_repeat_the_first_row() {
    let mut ui = Ui::default();
    ui.feed
        .tool("Inspect", "echo abcdefghijklmnopqrstuvwxyz0123456789");
    ui.feed.tool_result("Inspect", "ok");
    let closed = snapshot(&mut ui, 40, 18);
    click(&mut ui, &closed, "▸ echo");
    let short = snapshot(&mut ui, 40, 18);
    assert!(!short.contains("6789"));
    assert_eq!(short.matches("echo").count(), 1);
    click(&mut ui, &short, "+1 line · Show all");
    let full = snapshot(&mut ui, 40, 18);
    assert!(full.contains("6789") && full.contains("Output"));
    assert_eq!(full.matches("echo").count(), 1);
    click(&mut ui, &full, "Collapse");
    assert_eq!(snapshot(&mut ui, 40, 18), short);
    let wide = snapshot(&mut ui, 80, 18);
    assert!(wide.contains("6789") && !wide.contains("Show all"));
}

#[test]
fn legacy_output_is_not_mistaken_for_a_command_and_long_lines_are_bounded() {
    let mut ui = Ui::default();
    ui.feed.tool("Old record", "");
    ui.feed.tool_result(
        "Old record",
        &("$ not a command ".to_owned() + &"猫".repeat(800) + "end"),
    );
    let closed = snapshot(&mut ui, 45, 18);
    assert!(!closed.contains("not a command"));
    click(&mut ui, &closed, "▸ Details");
    let preview = snapshot(&mut ui, 45, 18);
    assert!(!preview.contains("Command") && preview.contains("Output"));
    assert!(preview.contains("$ not a command") && preview.contains("+1 line · Show all"));
    assert!(!preview.contains("end"));
}

#[test]
fn per_file_disclosures_and_highlights_survive_live_saves() {
    let mut ui = Ui::default();
    let first = "M docs/grove.svg +1 -1
@@ -50,2 +50,2 @@
 <text unchanged>
-<text old>
+<text new>abcdefghijklmnopqrstuvwxyzΩ
";
    let second = "A another file +2 -0
@@ -0,0 +1,2 @@
+one
+two
";
    let patch = first.to_owned() + second;
    ui.feed.tool("Update preview", "generate");
    ui.event(Update::Workspace(first.to_owned().into()));
    let before = snapshot(&mut ui, 80, 26);
    assert!(
        before.contains("┃  1 file · +1 −1")
            && !before.contains("During command")
            && before.contains("-<text old>")
            && before.contains("+<text new>")
    );
    assert!(!before.contains("unchanged"));
    click(&mut ui, &before, "Show more");
    ui.event(Update::Workspace(patch.clone().into()));
    let live = snapshot(&mut ui, 80, 32);
    assert!(live.contains("┃  2 files · +3 −1") && !live.contains("During command"));
    assert!(live.contains("unchanged") && !live.contains("+one"));
    ui.feed.tool_result("Updated", "");
    ui.feed.diff("Turn changes", patch.into(), false);
    let summary = snapshot(&mut ui, 80, 38);
    assert_eq!(summary.matches("2 files · +3 −1").count(), 2);
    assert!(summary.contains("╭─ Turn changes") && summary.contains("−1 ─╮"));
    assert!(!summary.contains("Expand all"));
    for theme in [Theme::Slate, Theme::Grove, Theme::Paper] {
        ui.theme = theme;
        let p = theme.palette();
        let mut t = Terminal::new(TestBackend::new(32, 38)).unwrap();
        t.draw(|f| ui.render(f, None)).unwrap();
        let cells = &t.backend().buffer().content;
        let tail = cells.iter().find(|c| c.symbol() == "Ω").unwrap();
        assert_eq!(tail.fg, p.good);
        assert_ne!(tail.bg, p.base);
        assert!(cells.iter().any(|c| c.symbol() == "┃" && c.fg == p.warn));
    }
}

#[test]
fn diff_links_survive_reflow_and_scrolling_to_the_last_line() {
    use crate::ui::feed::Scroll;
    let mut ui = Ui::default();
    let patch = "M src/lib.rs +2 -1
@@ -1 +1 @@
-old
+new
"
    .to_owned()
        + &" context
"
        .repeat(100)
        + "+end";
    ui.feed.diff("Edited", patch.into(), false);
    let before = snapshot(&mut ui, 80, 20);
    assert!(before.contains("src/lib.rs") && !before.contains("+new"));
    click(&mut ui, &before, "src/lib.rs");
    assert!(snapshot(&mut ui, 80, 20).contains("@@ -1 +1 @@"));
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
fn badge_stays_above_input_and_retains_last_timings_until_replaced() {
    use std::time::Duration;
    let mut ui = sample();
    ui.plan = true;
    ui.event(Update::Waiting);
    let idle = snapshot(&mut ui, 80, 24);
    assert!(
        idle.lines()
            .nth_back(1)
            .unwrap()
            .contains("~/projects/freehand")
            && idle.contains("● http2 —ms")
    );
    ui.event(Update::FirstResponse(Duration::from_millis(45)));
    ui.event(Update::Response {
        elapsed: Duration::from_millis(1420),
        ttft: Some(0.125),
        bytes: 1234,
    });
    let ready = snapshot(&mut ui, 80, 24);
    let border = ready.lines().find(|row| row.contains('╭')).unwrap();
    assert!(border.ends_with(" ● http2 45ms ─╮  "));
    assert!(!ready.lines().nth_back(1).unwrap().contains("http2"));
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
    assert_eq!(snapshot(&mut ui, 80, 24), ready);
    ui.prompt.set(
        "multi
line",
    );
    let waiting = snapshot(&mut ui, 60, 22);
    click(&mut ui, &waiting, "http2 45ms");
    assert!(snapshot(&mut ui, 60, 22).contains("Response  1420ms"));
    ui.event(Update::FirstResponse(Duration::from_millis(9)));
    let next = snapshot(&mut ui, 60, 22);
    assert!(next.contains("http2 9ms") && next.contains("Receiving response"));
    assert!(!next.contains("1420ms") && !next.contains("125ms"));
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
            } else {
                assert!(bottom.contains(if api { "API" } else { "self" }));
            }
        }
    }
}

#[test]
fn footer_stacks_shortcuts_and_command_resources_in_two_rows() {
    let mut ui = sample();
    let idle = snapshot(&mut ui, 144, 24);
    let top = idle.lines().nth_back(2).unwrap();
    let bottom = idle.lines().nth_back(1).unwrap();
    let shortcuts = top.split_once("F3 search").unwrap().0;
    assert_eq!(
        unicode_width::UnicodeWidthStr::width(shortcuts),
        bottom.find("? keys").unwrap()
    );
    assert!(!idle.contains("CPU") && !idle.contains('⚙'));
    ui.running = Some(freehand::shell::Running {
        command: "]52;c;secretcargo test --offline --locked --all-targets".into(),
        cpu: Some(25.0),
        ram: Some(12.5),
    });
    let mut t = Terminal::new(TestBackend::new(144, 24)).unwrap();
    t.draw(|f| ui.render(f, None)).unwrap();
    let frame = t.backend().buffer();
    let mut rows = frame.content.chunks(144).rev().skip(1);
    let lower = rows.next().unwrap();
    let upper = rows.next().unwrap();
    let x = upper.iter().position(|c| c.symbol() == "C").unwrap();
    assert_eq!(lower[x].symbol(), "R");
    let p = ui.theme.palette();
    for (row, used, color) in [(upper, 2, p.warn), (lower, 1, p.good)] {
        assert!(
            row[x + 4..x + 4 + used]
                .iter()
                .all(|c| c.symbol() == "━" && c.fg == color)
        );
        assert_eq!(row[x + 4 + used].fg, p.edge);
    }
    let bottom: String = lower.iter().map(|c| c.symbol()).collect();
    assert!(
        bottom.contains("⚙ cargo test --offline --locked…"),
        "{bottom}"
    );
    assert!(bottom.contains("12.5%") && !bottom.contains("secret"));
    let gear = lower.iter().position(|c| c.symbol() == "⚙").unwrap();
    assert!(upper[gear..x].iter().all(|c| c.symbol() == " "));
    let active = snapshot(&mut ui, 80, 24);
    assert!(active.contains("F3 search") && active.contains("? keys") && active.contains("⚙ "));
    assert!(active.contains("25.0%") && active.contains("12.5%") && active.contains("42%  $0.023"));
    assert!(!snapshot(&mut ui, 40, 24).contains("CPU"));
    ui.running = None;
    assert_eq!(snapshot(&mut ui, 144, 24), idle);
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

#[test]
fn live_border_reserves_connection_and_keeps_queued_input_above_it() {
    let mut ui = sample();
    ui.plan = true;
    ui.prompt.set("draft");
    for _ in 0..32 {
        ui.feed.line("older output");
    }
    ui.feed.markdown("Last response");
    ui.event(Update::Waiting);
    ui.feed.bytes = 48;
    let (control, _rx) = Control::new();
    control.enqueue("queued question".into());
    for width in [80, 40] {
        let mut t = Terminal::new(TestBackend::new(width, 28)).unwrap();
        t.draw(|f| ui.render(f, Some((&control, Instant::now()))))
            .unwrap();
        let rows: Vec<String> = t
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect();
        let i = rows.iter().position(|row| row.contains("╭─")).unwrap();
        assert!(rows[i - 5].contains("Last response"), "{rows:?}");
        assert!(rows[i - 4].trim().is_empty());
        assert!(rows[i - 3].contains("queued question"));
        assert!(rows[i - 2].trim().is_empty() && rows[i - 1].trim().is_empty());
        assert!(rows[i].contains("╭─ ● Thinking") && rows[i].contains("● http2 —ms ─╮"));
        assert_eq!(rows[i].contains("~12 tokens · Esc stop"), width == 80);
        assert!(rows[i + 1].trim_matches([' ', '│']).is_empty());
        assert!(rows[i + 2].contains("│   ▸ draft"));
        assert!(rows[i + 3].trim_matches([' ', '│']).is_empty());
        assert!(rows[i + 4].contains("╰─"));
        let bar = rows.iter().position(|row| row.contains("42%")).unwrap();
        assert!(rows[bar + 1].contains('🧠'));
        assert_eq!(bar + 3, rows.len());
        assert!(rows[bar + 2].trim().is_empty());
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
        let top = rows.iter().position(|row| row.contains("╭─")).unwrap();
        let bottom = rows.iter().position(|row| row.contains("╰──")).unwrap();
        let padding = usize::from(h >= 24);
        assert!(rows[top + 1 + padding].contains("first"));
        assert!(rows[bottom - 1 - padding].contains("second"));
        if h >= 24 {
            assert!(rows[top - 2..top].iter().all(|line| line.trim().is_empty()));
        }
        assert!(rows[bottom + 1].contains("42%"));
        assert!(rows[bottom + 2].contains("~/projects/freehand"));
        assert!(rows[bottom + 3].trim().is_empty());
    }
}

#[test]
fn badge_measures_completed_draw_intervals_and_forgets_idle_samples() {
    let mut ui = sample();
    let now = Instant::now();
    for i in (0..=10).rev() {
        ui.draw_rate
            .0
            .push_back(now - Duration::from_millis(60 * i));
    }
    ui.event(Update::FirstResponse(Duration::from_millis(27)));
    let screen = snapshot(&mut ui, 80, 24);
    assert!(screen.contains("● ws 27ms · 17 fps ─╮"));
    click(&mut ui, &screen, "17 fps");
    assert!(snapshot(&mut ui, 80, 24).contains("First WS event  27ms"));
    assert_eq!(ui.draw_rate.fps(now + Duration::from_secs(2)), None);
}

#[test]
fn select_all_and_cut_preserve_draft_text_and_leave_the_chat_alone() {
    let mut ui = sample();
    let draft = "  Héllo\n猫 and a blank line\n\n";
    ui.prompt.set(draft);
    let shortcut = |ui: &mut Ui, ch| {
        ui.input(InputEvent::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::CONTROL,
        )));
    };
    shortcut(&mut ui, 'x');
    assert_eq!(ui.prompt.area.lines().join("\n"), draft);
    shortcut(&mut ui, 'a');
    assert!(ui.prompt.area.is_selecting());
    assert!(snapshot(&mut ui, 80, 24).contains("Héllo"));
    shortcut(&mut ui, 'x');
    assert_eq!(ui.interaction.clipboard, draft);
    assert_eq!(ui.prompt.area.lines(), [""]);
    assert!(snapshot(&mut ui, 80, 24).contains("List files"));
    assert!(ui.prompt.area.undo());
    assert_eq!(ui.prompt.area.lines().join("\n"), draft);
    shortcut(&mut ui, 'a');
    ui.input(InputEvent::Paste("replacement".into()));
    assert_eq!(ui.prompt.area.lines(), ["replacement"]);
    shortcut(&mut ui, 'a');
    key(&mut ui, KeyCode::Esc);
    assert!(!ui.prompt.area.is_selecting());
}

#[tokio::test]
async fn resume_restores_the_original_patch_and_last_turn_without_using_model_history() {
    use crate::ui::history;
    use freehand::session::{Mode, Session};
    let home = tempfile::tempdir().unwrap();
    let open = |id: Option<&str>| {
        Session::open(
            home.path(),
            home.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            id,
        )
        .unwrap()
    };
    let mut session = open(None);
    session.save().await.unwrap();
    let id = session.meta.id.clone();
    let model = session.dir.join("transcript.json");
    let before = std::fs::read(&model).unwrap();
    session.journal("user", "change it").await.unwrap();
    session.journal("assistant", "done").await.unwrap();
    let patch = "M file.rs +1 -1\n@@ -1,2 +1,2 @@\n context\n-old\n+new\n";
    freehand::session::journal::record_diff(
        "diff",
        &session,
        "Edited 1 file".into(),
        patch.to_owned().into(),
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(model).unwrap(), before);
    drop(session);
    let session = open(Some(&id));
    let mut ui = Ui::default();
    history::replay(&mut ui.feed, &session.dir, &Default::default()).unwrap();
    let preview = snapshot(&mut ui, 80, 24);
    assert!(preview.contains("1 file · +1 −1") && !preview.contains("@@"));
    click(&mut ui, &preview, "file.rs");
    let full = snapshot(&mut ui, 80, 24);
    assert!(full.contains("@@ -1,2") && full.contains("Collapse"));
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| ui.render(f, None)).unwrap();
    let p = ui.theme.palette();
    for (text, color) in [("-old", p.error), ("+new", p.good)] {
        let (y, row) = full
            .lines()
            .enumerate()
            .find(|(_, row)| row.contains(text))
            .unwrap();
        let x = row.split_once(text).unwrap().0.chars().count();
        assert_eq!(t.backend().buffer()[(x as u16, y as u16)].fg, color);
    }
    session.journal("user", "no changes").await.unwrap();
    session.journal("diff", "../invalid").await.unwrap();
    session.journal("assistant", "later answer").await.unwrap();
    let mut ui = Ui::default();
    history::replay(&mut ui.feed, &session.dir, &Default::default()).unwrap();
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
            .position(|row| row.contains("● Resumed"))
            .unwrap();
        assert!(rows[i - 1].trim().is_empty() && rows[i + 1].trim().is_empty());
        assert!(rows[i - 2].contains("earlier") && rows[i + 2].contains("later"));
        assert_eq!(rows[i].contains("18 calls · model ●●●○ · 42%"), width == 80);
    }
}

#[tokio::test]
async fn resumed_file_actions_default_to_no_and_restore_the_selected_boundary() -> anyhow::Result<()>
{
    use crate::ui::{Input, history};
    use freehand::session::{Mode, Session, journal, undo::Snapshots};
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
        .unwrap();
    let x = row.split_once("M a file.txt").unwrap().0.chars().count() as u16;
    mouse(&mut ui, MouseEventKind::Down(Left), x, y as u16);
    mouse(&mut ui, MouseEventKind::Up(Left), x, y as u16);
    let screen = snapshot(&mut ui, 80, 32);
    assert!(
        screen
            .split_once("╭─ Changes")
            .unwrap()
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
        .unwrap();
    let x = line.split_once(" Yes ").unwrap().0.chars().count() as u16;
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
    let (_, summary) = screen.split_once("╭─ Changes").unwrap();
    assert!(summary.contains("1 file · +1 −1"), "{screen}");
    assert!(summary.contains("+middle") && !summary.contains("+extra"));
    let mut resumed = Ui::default();
    history::replay(&mut resumed.feed, &session.dir, &Default::default())?;
    std::mem::swap(&mut ui.feed, &mut resumed.feed);
    let screen = snapshot(&mut ui, 80, 32);
    assert!(
        screen
            .split_once("╭─ Changes")
            .unwrap()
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
    for (label, previous) in [("first", "ls"), ("second", "╰")] {
        let i = lines.iter().position(|l| l.contains(label)).unwrap();
        assert!(
            lines[i - 1].trim().is_empty() && lines[i - 2].contains(previous),
            "{screen}"
        );
    }
}

#[test]
fn inline_preview_shows_three_changes_and_expands_without_a_title() {
    let mut ui = Ui::default();
    let first = "M src/main.rs +3 -1\n@@ -2,2 +2,4 @@\n untouched\n-old\n+one\n+two\n+three\n";
    ui.feed.inline_diff(first.to_owned().into());
    let short = snapshot(&mut ui, 70, 26);
    for word in ["-old", "+one", "+two", "Show more"] {
        assert!(short.contains(word));
    }
    for word in ["During command", "+three", "untouched", "@@"] {
        assert!(!short.contains(word));
    }
    click(&mut ui, &short, "Show more");
    let full = snapshot(&mut ui, 70, 26);
    assert!(full.contains("+three") && full.contains("untouched"));
    let mut t = Terminal::new(TestBackend::new(70, 26)).unwrap();
    t.draw(|f| ui.render(f, None)).unwrap();
    let cells = &t.backend().buffer().content;
    let arrow = cells.iter().position(|c| c.symbol() == "▴").unwrap();
    assert!(cells[arrow].modifier.contains(Modifier::UNDERLINED));
    assert!(
        cells[arrow - 3..arrow]
            .iter()
            .all(|c| !c.modifier.contains(Modifier::UNDERLINED))
    );
    click(&mut ui, &full, "Collapse");
    assert_eq!(snapshot(&mut ui, 70, 26), short);
    ui.feed
        .inline_diff(format!("{first}A notes +1 -0\n+more\n").into());
    let multi = snapshot(&mut ui, 70, 26);
    assert!(multi.contains("▸ M src/main.rs") && multi.contains("▸ A notes"));
    assert!(!multi.contains("+one") && !multi.contains("Show more") && !multi.contains("+more"));
}

#[tokio::test]
async fn undo_marks_matching_file_rows_then_turn_undo_marks_the_whole_border() -> anyhow::Result<()>
{
    use freehand::session::{Mode, Session, undo::Snapshots};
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
            .unwrap()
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
        .unwrap();
    assert_eq!(t.backend().buffer()[(6, y as u16)].fg, p.muted);
    Ok(())
}

#[tokio::test]
async fn undoing_a_delete_can_bring_a_canceled_addition_back_into_the_turn_summary()
-> anyhow::Result<()> {
    use crate::ui::history;
    use freehand::session::{Mode, Session, journal, undo::Snapshots};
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
        let (inline, end) = screen.split_once("╭─ Turn changes").unwrap();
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

#[test]
fn collapse_all_only_closes_the_clicked_diff_and_not_on_disclaimer_clicks() {
    let mut ui = Ui::default();
    ui.feed.diff(
        "Turn changes",
        "@@ older @@\n+keep open\n".to_owned().into(),
        true,
    );
    ui.feed.diff(
        "Changes",
        "M first +1 -0\n+one\nM second +1 -0\n+two\n"
            .to_owned()
            .into(),
        true,
    );
    let open = snapshot(&mut ui, 90, 38);
    let footer = open
        .lines()
        .find(|row| row.contains("Collapse all"))
        .unwrap();
    assert!(
        footer.contains("│  ▴ Collapse all") && footer.trim_end().ends_with("other processes  │"),
        "{footer}"
    );
    click(&mut ui, &open, "other processes");
    assert_eq!(snapshot(&mut ui, 90, 38), open);
    let narrow = snapshot(&mut ui, 35, 38);
    click(&mut ui, &narrow, "Collapse all");
    let closed = snapshot(&mut ui, 90, 38);
    assert!(
        closed.contains("+keep open")
            && closed.contains("▸ M first")
            && closed.contains("▸ M second")
    );
    assert!(
        !closed.contains("Collapse all") && !closed.contains("+one") && !closed.contains("+two")
    );
    click(&mut ui, &closed, "M second");
    let second = snapshot(&mut ui, 90, 38);
    assert!(second.contains("+two") && !second.contains("+one") && second.contains("Collapse all"));
}

#[test]
fn fallback_command_title_occupies_no_row_live_or_after_replay() -> anyhow::Result<()> {
    use crate::ui::history;
    let mut ui = Ui::default();
    let command = "pwd\n  echo   next";
    let summary = "pwd echo next · exit 1 · 0.2s";
    let output = "line1\nline2\nline3\nline4";
    ui.feed.tool("pwd echo next", command);
    let closed = snapshot(&mut ui, 80, 25);
    assert_eq!(closed.matches("pwd").count(), 1);
    click(&mut ui, &closed, "▸ pwd");
    let running = snapshot(&mut ui, 80, 25);
    assert!(running.contains("Output · running"));
    click(&mut ui, &running, "Show all");
    ui.feed.tool_result(summary, output);
    let preview = snapshot(&mut ui, 80, 25);
    assert_eq!(preview.matches("pwd").count(), 1);
    assert!(preview.contains("echo   next") && preview.contains("Output · exit 1 · 0.2s"));
    click(&mut ui, &preview, "Show all");
    let full = snapshot(&mut ui, 80, 25);
    assert!(full.contains("line4"));
    click(&mut ui, &full, "▾ pwd");
    assert_eq!(snapshot(&mut ui, 80, 25), closed);

    let dir = tempfile::tempdir()?;
    let long = format!("echo {}", "猫".repeat(140));
    let mut journal = String::new();
    for (cmd, title) in [
        (command, summary),
        (&long, &format!("echo {} · exit 0 · 1.2s", "猫".repeat(115))),
        ("ls", "List files · exit 0 · 0.1s"),
    ] {
        journal.push_str(
            &serde_json::json!({"role":"tool", "command":cmd, "text":title, "output":output})
                .to_string(),
        );
        journal.push('\n');
    }
    std::fs::write(dir.path().join("journal.jsonl"), journal)?;
    let mut resumed = Ui::default();
    history::replay(&mut resumed.feed, dir.path(), &Default::default())?;
    let screen = snapshot(&mut resumed, 80, 25);
    let mut lines = screen.lines().skip_while(|l| !l.contains("pwd"));
    for expected in ["▸ pwd", "▸ echo", "List files · exit 0", "▸ ls"] {
        assert!(lines.next().unwrap().contains(expected), "{screen}");
    }
    click(&mut resumed, &screen, "▸ pwd");
    assert!(snapshot(&mut resumed, 80, 25).contains("Output · exit 1 · 0.2s"));
    Ok(())
}
