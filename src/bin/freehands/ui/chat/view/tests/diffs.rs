use super::*;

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
    let patch = format!("{first}{second}");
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
    assert!(summary.contains("╭─ Turn edits") && summary.contains("−1 ─╮"));
    assert!(!summary.contains("Expand all"));
    for theme in [Theme::Slate, Theme::Grove, Theme::Paper] {
        ui.theme = theme;
        let p = theme.palette();
        let mut t = Terminal::new(TestBackend::new(32, 38)).expect("test terminal");
        t.draw(|f| ui.render(f, None)).expect("draw ui");
        let cells = &t.backend().buffer().content;
        let tail = cells
            .iter()
            .find(|c| c.symbol() == "Ω")
            .expect("tail glyph");
        assert_eq!(tail.fg, p.good);
        assert_ne!(tail.bg, p.base);
        assert!(cells.iter().any(|c| c.symbol() == "┃" && c.fg == p.warn));
    }
}

#[test]
fn diff_links_survive_reflow_and_scrolling_to_the_last_line() {
    use crate::ui::chat::feed::Scroll;
    let mut ui = Ui::default();
    let patch = format!(
        "M src/lib.rs +2 -1\n@@ -1 +1 @@\n-old\n+new\n{}+end",
        " context\n".repeat(100)
    );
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
fn inline_notices_skip_empty_totals_and_keep_the_list_control() {
    let mut ui = Ui::default();
    let notices = "Ignored: a\nIgnored: b\nIgnored: c\nIgnored: d\n";
    ui.feed.inline_diff(notices.to_owned().into());
    let preview = snapshot(&mut ui, 70, 24);
    let first = preview
        .lines()
        .find(|line| line.contains('┃'))
        .expect("rail");
    assert!(first.contains("Ignored: a"));
    assert!(!preview.contains("Ignored: d"));
    click(&mut ui, &preview, "Show 1 more");
    assert!(snapshot(&mut ui, 70, 24).contains("Ignored: d"));

    ui.feed
        .inline_diff("M src/lib.rs +1 -0\n+new\nIgnored: a\n".to_owned().into());
    let mixed = snapshot(&mut ui, 70, 24);
    assert!(mixed.contains("1 file · +1 −0") && mixed.contains("Ignored: a"));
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
    let mut t = Terminal::new(TestBackend::new(70, 26)).expect("test terminal");
    t.draw(|f| ui.render(f, None)).expect("draw ui");
    let cells = &t.backend().buffer().content;
    let arrow = cells
        .iter()
        .position(|c| c.symbol() == "▴")
        .expect("collapse arrow");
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

#[test]
fn collapse_all_only_closes_the_clicked_diff_without_a_disclaimer() {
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
        .expect("collapse all footer row");
    assert!(footer.contains("│  ▴ Collapse all") && !open.contains("other processes"));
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
fn confirmed_peer_is_a_green_notice_not_an_undoable_local_file() {
    let mut ui = Ui::default();
    ui.feed.diff("Turn changes", "Peer a1b2c3d4 edited README.md\nM mine.txt +1 -0\n@@ -1 +1 @@\n+mine\nShared: other.txt · not undoable\n".to_owned().into(), false);
    let screen = snapshot(&mut ui, 96, 25);
    assert!(screen.contains("Peer a1b2c3d4 edited README.md"));
    assert!(screen.contains("other.txt") && !screen.contains("not undoable"));
    assert!(screen.contains("1 file · +1 −0"));
    assert!(!screen.contains("Undo") && !screen.contains("Patch"));
    let p = ui.theme.palette();
    let mut t = Terminal::new(TestBackend::new(96, 25)).expect("terminal");
    t.draw(|f| ui.render(f, None)).expect("draw");
    for (name, color) in [
        ("Peer a1b2c3d4", p.good),
        ("mine.txt", p.warn),
        ("other.txt", p.warn),
    ] {
        let y = screen.lines().position(|l| l.contains(name)).expect("row") as u16;
        assert_eq!(t.backend().buffer()[(6, y)].fg, color, "{name}");
    }
    click(&mut ui, &screen, "mine.txt");
    assert!(snapshot(&mut ui, 96, 25).contains("+mine"));
}

fn many_files(count: usize) -> String {
    (0..count)
        .map(|i| format!("M src/file-{i}.rs +2 -1\n@@ hunk @@\n-old\n+new-{i}\n+extra\n"))
        .collect()
}

#[test]
fn large_turn_diff_keeps_three_files_and_preserves_review_state() {
    let mut ui = Ui::default();
    ui.feed.diff("Turn changes", many_files(12).into(), false);
    let summary = snapshot(&mut ui, 82, 42);
    assert!(summary.contains("▸ Turn edits · 12 files · +24 −12"));
    assert_eq!(summary.matches("src/file-").count(), 3);
    assert!(summary.contains("Show 9 more"));
    let narrow = snapshot(&mut ui, 36, 42);
    assert!(narrow.contains("Show 9 more"));
    click(&mut ui, &narrow, "Show 9 more");
    let files = snapshot(&mut ui, 82, 42);
    assert!(files.contains("▾ Turn edits") && files.contains("src/file-11.rs"));
    assert!(!files.contains("+new-"));
    click(&mut ui, &files, "file-2.rs");
    let reviewed = snapshot(&mut ui, 82, 42);
    click(&mut ui, &reviewed, "Show fewer files");
    let preview = snapshot(&mut ui, 82, 42);
    assert!(preview.contains("+new-2") && preview.contains("Show 9 more"));
    assert_eq!(preview.matches("src/file-").count(), 3);
    click(&mut ui, &preview, "Turn edits");
    assert_eq!(snapshot(&mut ui, 82, 42), reviewed);
}

#[test]
fn live_diff_previews_three_files_and_keeps_the_choice_across_updates() {
    let mut ui = Ui::default();
    ui.feed.inline_diff(many_files(3).into());
    let three = snapshot(&mut ui, 80, 36);
    assert!(three.contains("file-2.rs") && !three.contains("Show more"));
    for count in [4, 7, 8, 62] {
        ui.feed.inline_diff(many_files(count).into());
        let preview = snapshot(&mut ui, 80, 36);
        assert_eq!(preview.matches("src/file-").count(), 3, "{preview}");
        assert!(
            preview.contains("file-2.rs") && preview.contains(&format!("Show {} more", count - 3))
        );
        assert!(preview.contains(&format!("{count} files · +{} −{count}", count * 2)));
    }
    let preview = snapshot(&mut ui, 80, 36);
    click(&mut ui, &preview, "file-1.rs");
    let reviewed = snapshot(&mut ui, 80, 36);
    assert!(reviewed.contains("+new-1"));
    click(&mut ui, &reviewed, "Show 59 more");
    ui.feed.inline_diff(many_files(64).into());
    assert!(snapshot(&mut ui, 80, 24).contains("file-0.rs"));
    ui.feed.scroll(crate::ui::chat::feed::Scroll::Latest);
    let end = snapshot(&mut ui, 80, 24);
    assert!(end.contains("file-63.rs"));
    click(&mut ui, &end, "Show fewer files");
    let short = snapshot(&mut ui, 80, 36);
    assert!(short.contains("+new-1") && short.contains("Show 61 more"));
    assert_eq!(short.matches("src/file-").count(), 3);
}

#[test]
fn grouped_diff_reports_notices_separately_from_file_totals() {
    let mut ui = Ui::default();
    let patch = format!(
        "{}Peer a1b2c3d4 edited README.md\nShared: other.txt\n",
        many_files(6)
    );
    ui.feed.diff("Changes", patch.into(), true);
    let summary = snapshot(&mut ui, 90, 36);
    assert!(summary.contains("▸ Changes · 6 files · +12 −6 · 2 notices"));
    assert!(summary.contains("Show 3 more"));
    click(&mut ui, &summary, "6 files");
    let expanded = snapshot(&mut ui, 90, 36);
    assert!(expanded.contains("Peer a1b2c3d4 edited README.md") && expanded.contains("other.txt"));
    assert!(!expanded.contains("+new-"));
}

#[test]
fn peer_turns_have_green_outlines_during_and_between_turns() {
    let mut ui = Ui::default();
    let title = "Peer a1b2c3d4 · Turn changes";
    let notice = "Peer a1b2c3d4 edited README.md\n".to_owned();
    ui.event(Update::Workspace(notice.clone().into()));
    ui.feed.diff("Turn changes", notice.into(), false);
    ui.feed.peer_diff(
        title,
        "A foo.md +1 -0\n@@ -0,0 +1 @@\n+hello\n".to_owned().into(),
    );
    ui.feed.peer_diff(title, many_files(8).into());
    let screen = snapshot(&mut ui, 94, 40);
    assert!(screen.contains("▸ Peer a1b2c3d4 · Turn changes · 8 files · +16 −8"));
    assert!(screen.contains("╭─ Peer a1b2c3d4 · Turn changes"));
    assert!(!screen.contains("Undo") && !screen.contains("external edits"));
    for theme in [Theme::Slate, Theme::Grove, Theme::Paper] {
        ui.theme = theme;
        let mut t = Terminal::new(TestBackend::new(94, 40)).expect("terminal");
        t.draw(|f| ui.render(f, None)).expect("draw ui");
        let cells = t.backend().buffer();
        let mut corners = 0;
        for (y, line) in screen.lines().enumerate() {
            if !line.trim_start().starts_with('│') || !line.starts_with("   ") {
                continue;
            }
            if line.contains("╭─") || line.contains("╰─") {
                corners += 1;
            }
            for (x, c) in line.chars().enumerate() {
                if x >= 6 && matches!(c, '┃' | '│' | '╭' | '╮' | '╯' | '╰') {
                    assert_eq!(
                        cells[(x as u16, y as u16)].fg,
                        theme.palette().good,
                        "{line}"
                    );
                }
            }
        }
        assert_eq!(corners, 6);
    }
    click(&mut ui, &screen, "foo.md");
    let opened = snapshot(&mut ui, 94, 40);
    assert!(opened.contains("+hello") && !opened.contains("Undo"));
    click(&mut ui, &opened, "8 files");
    let large = snapshot(&mut ui, 94, 40);
    assert!(large.contains("file-7.rs") && !large.contains("Undo"));
    // Keep the author rather than anonymous totals on narrow screens.
    let narrow = snapshot(&mut ui, 40, 60);
    assert_eq!(narrow.matches("Peer a1b2c3d4").count(), 4);
}

#[test]
fn task_toggle_preserves_peer_changes_messages_and_local_diff_order() {
    let mut ui = Ui::default();
    ui.feed.tool("First task", "edit a");
    ui.feed.inline_diff(
        "M first.rs +1 -0\n+first\nPeer 12345678 edited shared.rs\n"
            .to_owned()
            .into(),
    );
    ui.feed.tool_result("First task", "ok");
    ui.feed.markdown("Progress report");
    ui.feed.peer_diff(
        "Peer a1b2c3d4 · Turn changes",
        "A other.rs +1 -0\n+peer\n".to_owned().into(),
    );
    ui.event(Update::Steered("Adjust scope".into()));
    ui.feed.tool("Second task", "edit b");
    let live = snapshot(&mut ui, 90, 55);
    click(&mut ui, &live, "▾ Tasks (2)");
    ui.feed
        .inline_diff("M temporary.rs +1 -0\n+temp\n".to_owned().into());
    ui.feed.inline_diff(String::new().into());
    ui.feed
        .inline_diff("M second.rs +1 -0\n+second\n".to_owned().into());
    ui.feed.end_tools();
    ui.feed.diff(
        "Turn changes",
        "M final.rs +1 -0\n+final\n".to_owned().into(),
        false,
    );
    let closed = snapshot(&mut ui, 90, 55);
    assert!(!closed.contains("first.rs") && !closed.contains("second.rs"));
    for label in [
        "Peer 12345678 edited shared.rs",
        "Progress report",
        "Peer a1b2c3d4",
        "other.rs",
        "Adjust scope",
        "final.rs",
    ] {
        assert!(closed.contains(label), "{label}");
    }
    click(&mut ui, &closed, "▸ Tasks (2)");
    let open = snapshot(&mut ui, 90, 55);
    let mut rest = open.as_str();
    for label in [
        "First task",
        "first.rs",
        "shared.rs",
        "Progress report",
        "other.rs",
        "Adjust scope",
        "Second task",
        "second.rs",
        "final.rs",
    ] {
        rest = rest.split_once(label).expect("chronological row").1;
    }
    assert!(!open.contains("temporary.rs"));
    click(&mut ui, &open, "▾ Tasks (2)");
    assert_eq!(snapshot(&mut ui, 90, 55), closed);
}

#[test]
fn turn_edits_groups_unattributed_files_and_keeps_disclosures_clickable() {
    let mut ui = Ui::default();
    ui.feed.diff("Turn changes", "Unknown: mystery.rs\nM mystery.rs +1 -0\n+changed\nExternal: editor.rs\nM editor.rs +1 -0\n+editor\nM local.rs +1 -0\n+ours\nShared: old.rs\n".to_owned().into(),false);
    let screen = snapshot(&mut ui, 90, 32);
    let (local, other) = screen
        .split_once("Other changes")
        .expect("separate section");
    assert!(local.contains("Turn edits") && local.contains("local.rs"));
    for name in ["mystery.rs", "editor.rs", "old.rs"] {
        assert_eq!(other.matches(name).count(), 1);
    }
    let column = |name: &str| {
        other
            .lines()
            .find_map(|row| row.split_once(name))
            .expect("file row")
            .0
            .chars()
            .count()
    };
    assert_eq!(column("old.rs"), column("mystery.rs"));
    for label in ["Shared:", "External:", "Unknown:", "May include", "Undo"] {
        assert!(!screen.contains(label));
    }
    click(&mut ui, &screen, "mystery.rs");
    let expanded = snapshot(&mut ui, 90, 32);
    assert!(expanded.contains("+changed") && !expanded.contains("+ours"));
}

#[test]
fn one_ownership_notice_covers_every_command_patch_for_the_same_file() {
    let mut ui = Ui::default();
    ui.feed.diff(
        "Turn changes",
        "Unknown: attribution.rs
M attribution.rs +48 -0
@@ first @@
+one
M attribution.rs +25 -0
@@ second @@
+two
M attribution.rs +1 -1
@@ third @@
-old
+three
M attribution.rs.bak +1 -0
+separate
"
        .to_owned()
        .into(),
        false,
    );
    let closed = snapshot(&mut ui, 96, 32);
    let (local, other) = closed.split_once("Other changes").expect("section");
    assert!(local.contains("attribution.rs.bak"));
    assert!(!local.contains("attribution.rs "));
    assert_eq!(other.matches("attribution.rs").count(), 1);
    assert!(other.contains("+74 −1") && !other.contains("Undo"));
    assert!(closed.contains("2 files · +75 −1"));
    click(&mut ui, &closed, "▸ M attribution.rs ");
    let expanded = snapshot(&mut ui, 96, 32);
    let mut rows = expanded.lines();
    for hunk in ["+one", "+two", "-old", "+three"] {
        assert!(rows.any(|row| row.contains(hunk)), "{hunk}");
    }
    assert!(!expanded.contains("+separate"));
}
