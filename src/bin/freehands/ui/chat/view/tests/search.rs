use super::*;

#[test]
fn f4_filters_whole_messages_without_submitting_or_editing_the_draft() {
    let mut ui = sample();
    ui.feed.user("Cargo build\nsecond line");
    ui.prompt.set("/mo");
    ui.prompt.suggest();
    let original = snapshot(&mut ui, 100, 38);
    key(&mut ui, KeyCode::F(4));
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
    key(&mut ui, KeyCode::F(4));
    ui.input(InputEvent::Paste("\x1b[31m猫é".into()));
    let mut t = Terminal::new(TestBackend::new(70, 20)).expect("test terminal");
    let p = ui.theme.palette();
    t.draw(|f| ui.render(f, None)).expect("draw ui");
    let marked = t
        .backend()
        .buffer()
        .content
        .iter()
        .filter(|c| c.bg == p.warn)
        .map(|c| c.symbol())
        .collect::<String>();
    assert_eq!(marked, "猫É猫é");
    key(&mut ui, KeyCode::F(4));
    t.draw(|f| ui.render(f, None)).expect("draw ui");
    assert!(t.backend().buffer().content.iter().all(|c| c.bg != p.warn));
}

#[test]
fn search_updates_only_as_streamed_messages_become_visible() {
    let mut ui = Ui::default();
    ui.event(Update::Text("Intro\n\n".into()));
    key(&mut ui, KeyCode::F(4));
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
    use crate::ui::chat::feed::Scroll;
    let mut ui = Ui::default();
    for i in 0..30 {
        ui.feed.user(&format!("keep {i:02} {}", "wrap ".repeat(10)));
        ui.feed.markdown("omit");
    }
    ui.prompt.set("a draft\nwith two lines");
    snapshot(&mut ui, 45, 19);
    ui.feed.scroll(Scroll::PageUp);
    let original = snapshot(&mut ui, 45, 19);
    key(&mut ui, KeyCode::F(4));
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
fn highlights_follow_wrapped_words_and_leave_cached_scroll_cells_clean() {
    let mut ui = Ui::default();
    ui.feed
        .user(&format!("{}LongUniqueNeedle", "context ".repeat(800)));
    let mut t = Terminal::new(TestBackend::new(15, 14)).expect("test terminal");
    let p = ui.theme.palette();
    let mut highlights = |ui: &mut Ui| {
        t.draw(|f| ui.render(f, None)).expect("draw ui");
        t.backend()
            .buffer()
            .content
            .iter()
            .filter(|c| c.bg == p.warn)
            .map(|c| c.symbol())
            .collect::<String>()
    };
    assert_eq!(highlights(&mut ui), "");
    key(&mut ui, KeyCode::F(4));
    ui.input(InputEvent::Paste("uniqueneedle".into()));
    assert_eq!(highlights(&mut ui), "UniqueNeedle");
    key(&mut ui, KeyCode::Esc);
    assert_eq!(highlights(&mut ui), "");
}
