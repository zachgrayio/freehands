use super::*;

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
        ui.interaction.selection.clipboard,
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
    let x = s.find("alpha").expect("alpha text") as u16;
    mouse(&mut ui, MouseEventKind::Down(Left), x + 7, 0);
    mouse(&mut ui, MouseEventKind::Drag(Left), x + 3, 0);
    let mut t = Terminal::new(TestBackend::new(40, 18)).expect("test terminal");
    t.draw(|f| ui.render(f, None)).expect("draw ui");
    assert_eq!(
        t.backend().buffer()[(x + 3, 0)].bg,
        ui.theme.palette().accent
    );
    mouse(&mut ui, MouseEventKind::Up(Left), x + 3, 0);
    assert!(snapshot(&mut ui, 40, 18).contains("Copied to clipboard"));
    assert_eq!(ui.interaction.selection.clipboard, "ha界b");
}

#[test]
fn badge_stays_above_input_and_retains_last_timings_until_replaced() {
    use std::time::Duration;
    let mut ui = sample();
    ui.plan = true;
    ui.http = true;
    ui.event(Update::Waiting);
    let idle = snapshot(&mut ui, 80, 24);
    assert!(
        idle.lines()
            .nth_back(1)
            .expect("lower footer row")
            .contains("~/projects/freehands")
            && idle.contains("• http2 —ms")
    );
    ui.event(Update::FirstResponse(Duration::from_millis(45)));
    ui.event(Update::Response {
        elapsed: Duration::from_millis(1420),
        ttft: Some(0.125),
        bytes: 1234,
    });
    let ready = snapshot(&mut ui, 80, 24);
    let border = ready
        .lines()
        .find(|row| row.contains('╭'))
        .expect("composer top border");
    assert!(border.ends_with(" • http2 45ms ─╮  "));
    assert!(
        !ready
            .lines()
            .nth_back(1)
            .expect("lower footer row")
            .contains("http2")
    );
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
    for (width, http) in [(80, true), (40, true), (80, false)] {
        ui.http = http;
        let mut t = Terminal::new(TestBackend::new(width, 28)).expect("test terminal");
        t.draw(|f| {
            ui.render(
                f,
                Some(Activity {
                    control: Some(&control),
                    start: Instant::now(),
                }),
            )
        })
        .expect("draw ui");
        let rows: Vec<String> = t
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect();
        let i = rows
            .iter()
            .position(|row| row.contains("╭─"))
            .expect("composer top border");
        assert!(rows[i - 5].contains("Last response"), "{rows:?}");
        assert!(rows[i - 4].trim().is_empty());
        assert!(rows[i - 3].contains("queued question"));
        assert_eq!(rows[i - 3].contains("Alt+↑ recall"), width == 80);
        assert!(rows[i - 2].trim().is_empty() && rows[i - 1].trim().is_empty());
        let protocol = if http { "http2" } else { "ws" };
        // Waiting for the first response isn't a live steering window, even on WS.
        assert!(rows[i - 3].contains("next step"));
        assert!(rows[i + 4].contains("Next step"));
        assert!(
            rows[i].contains("╭─ • Thinking") && rows[i].contains(&format!("• {protocol} —ms ─╮"))
        );
        assert_eq!(rows[i].contains("~12 tokens · Esc stop"), width == 80);
        assert!(rows[i + 1].trim_matches([' ', '│']).is_empty());
        assert!(rows[i + 2].contains("│   ▸ draft"));
        assert!(rows[i + 3].trim_matches([' ', '│']).is_empty());
        assert!(rows[i + 4].contains("╰─"));
        let bar = rows
            .iter()
            .position(|row| row.contains("42%"))
            .expect("usage bar row");
        assert!(rows[bar + 1].contains('🧠'));
        assert_eq!(bar + 3, rows.len());
        assert!(rows[bar + 2].trim().is_empty());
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
    assert!(screen.contains("• ws 27ms · 17 fps ─╮"));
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
    assert_eq!(ui.interaction.selection.clipboard, draft);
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

#[test]
fn up_walks_whole_messages_and_down_returns_to_the_draft() {
    let mut ui = Ui::default();
    ui.feed.user("first");
    ui.feed.markdown("**first answer**");
    ui.feed.command("/usage");
    ui.feed.user("second\nquestion");
    ui.feed.tool("test", "cargo test");
    ui.feed.markdown("second answer");
    ui.prompt.set("");
    for text in [
        "second answer",
        "second\nquestion",
        "**first answer**",
        "first",
        "first",
    ] {
        key(&mut ui, KeyCode::Up);
        assert_eq!(ui.feed.selected(), Some(text));
    }
    key(&mut ui, KeyCode::Esc);
    ui.prompt.set("draft\nsecond line");
    snapshot(&mut ui, 60, 25);
    key(&mut ui, KeyCode::Up);
    assert!(ui.feed.selected().is_none());
    assert_eq!(ui.prompt.area.cursor().0, 0);
    key(&mut ui, KeyCode::Up);
    assert_eq!(ui.feed.selected(), Some("second answer"));
    key(&mut ui, KeyCode::Down);
    assert!(ui.feed.selected().is_none());
    assert_eq!(ui.prompt.area.lines(), ["draft", "second line"]);
}

#[test]
fn up_respects_soft_wrap_suggestions_and_alt_up_recall() {
    let mut ui = Ui::default();
    ui.feed.user("question");
    ui.prompt.set(&"word ".repeat(14));
    snapshot(&mut ui, 38, 25);
    assert!(ui.prompt.area.screen_cursor().row > 0);
    while ui.prompt.area.screen_cursor().row > 0 {
        let before = ui.prompt.area.screen_cursor().row;
        key(&mut ui, KeyCode::Up);
        assert!(ui.feed.selected().is_none());
        assert!(ui.prompt.area.screen_cursor().row < before);
    }
    key(&mut ui, KeyCode::Up);
    assert_eq!(ui.feed.selected(), Some("question"));
    key(&mut ui, KeyCode::Esc);
    ui.prompt.set("/");
    ui.prompt.suggest();
    key(&mut ui, KeyCode::Up);
    assert!(ui.feed.selected().is_none() && ui.prompt.index > 0);
    ui.prompt.set("");
    let recall = InputEvent::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    assert!(matches!(
        ui.handle(recall, false),
        crate::ui::chat::Input::Recall
    ));
}

#[test]
fn busy_enter_queues_and_ctrl_enter_steers() {
    use crate::ui::chat::Input;
    let mut ui = Ui::default();
    let enter = |m| InputEvent::Key(KeyEvent::new(KeyCode::Enter, m));
    ui.prompt.set("later");
    assert!(matches!(ui.handle(enter(KeyModifiers::NONE),false),Input::Submit(s) if s=="later"));
    ui.prompt.set("now");
    assert!(matches!(ui.handle(enter(KeyModifiers::CONTROL),false),Input::Steer(s) if s=="now"));
    ui.prompt.set("idle");
    assert!(matches!(ui.handle(enter(KeyModifiers::CONTROL),true),Input::Submit(s) if s=="idle"));
}

#[test]
fn steering_hint_uses_one_shortcut_and_learns_from_modified_enter() {
    use crate::ui::chat::Input;
    let mut ui = sample();
    let (key, modifier) = if cfg!(target_os = "macos") {
        ("Cmd+Enter", KeyModifiers::SUPER)
    } else {
        ("Ctrl+Enter", KeyModifiers::CONTROL)
    };
    let help = |ui: &mut Ui, expected: &str, omitted: &str| {
        ui.prompt.help = true;
        let text = snapshot(ui, 100, 36);
        assert_eq!(text.matches("Steer / step").count(), 1);
        assert!(text.contains(expected) && !text.contains(omitted));
        ui.prompt.help = false;
    };
    help(&mut ui, key, "Ctrl+G");
    ui.composer.show_ctrl_g = true;
    help(&mut ui, "Ctrl+G", key);
    ui.prompt.set("now");
    let priority = InputEvent::Key(KeyEvent::new(KeyCode::Enter, modifier));
    assert!(matches!(ui.handle(priority,false),Input::Steer(s) if s=="now"));
    help(&mut ui, key, "Ctrl+G");
}

#[test]
fn portable_priority_shortcut_respects_idle_search_and_multiline() {
    use crate::ui::chat::Input;
    let mut ui = sample();
    let priority = InputEvent::Key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    ui.prompt.set("part");
    for modifier in [KeyModifiers::ALT, KeyModifiers::SHIFT] {
        ui.handle(
            InputEvent::Key(KeyEvent::new(KeyCode::Enter, modifier)),
            false,
        );
        ui.handle(InputEvent::Paste("next".into()), false);
    }
    key(&mut ui, KeyCode::F(4));
    assert!(matches!(ui.handle(priority.clone(), false), Input::None));
    key(&mut ui, KeyCode::Esc);
    assert!(matches!(ui.handle(priority.clone(),false),Input::Steer(s) if s=="part\nnext\nnext"));
    ui.prompt.set("idle");
    assert!(matches!(ui.input(priority),Input::Submit(s) if s=="idle"));
    #[cfg(target_os = "macos")]
    {
        ui.prompt.set("cmd");
        let cmd = InputEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SUPER));
        assert!(matches!(ui.handle(cmd,false),Input::Steer(s) if s=="cmd"));
    }
}

#[test]
fn composer_clicks_use_the_displayed_queue_and_leave_drafts_intact() {
    use crate::ui::chat::Input;
    let mut ui = sample();
    let (control, _rx) = Control::new();
    let press = |ui: &mut Ui, busy: bool, label: &str, width: u16| {
        let mut t = Terminal::new(TestBackend::new(width, 24)).expect("test terminal");
        t.draw(|f| {
            ui.render(
                f,
                busy.then_some(Activity {
                    control: Some(&control),
                    start: Instant::now(),
                }),
            )
        })
        .expect("draw");
        let (x, y) = t
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .enumerate()
            .find_map(|(y, row)| {
                let text: String = row.iter().map(|c| c.symbol()).collect();
                let before = text.split_once(label)?.0;
                Some((before.chars().count() as u16, y as u16))
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        let event = |kind| {
            InputEvent::Mouse(MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert!(matches!(
            ui.handle(event(MouseEventKind::Down(Left)), !busy),
            Input::None
        ));
        ui.handle(event(MouseEventKind::Up(Left)), !busy)
    };
    ui.prompt.set("send");
    assert!(matches!(press(&mut ui,false,"↑ Send",80),Input::Submit(s) if s=="send"));
    ui.prompt.set("later");
    assert!(matches!(press(&mut ui,true," Queue ",80),Input::Submit(s) if s=="later"));
    ui.prompt.set("now");
    assert!(matches!(press(&mut ui,true,"Next step",40),Input::Steer(s) if s=="now"));
    ui.prompt.set("draft");
    ui.followups
        .extend(["hidden", "/already expanded\nsecond line", "keep", "last"].map(str::to_string));
    assert!(
        matches!(press(&mut ui,true," ↗ ",40),Input::Promote(s) if s=="/already expanded\nsecond line")
    );
    assert!(matches!(press(&mut ui, true, " × ", 40), Input::None));
    assert_eq!(ui.followups, ["keep", "last"]);
    assert!(matches!(press(&mut ui, true, " ■ ", 24), Input::Cancel));
    assert_eq!(ui.prompt.area.lines(), ["draft"]);
}

#[test]
fn pasted_images_move_and_delete_as_markers_and_send_in_editor_order() {
    use crate::ui::chat::prompt::Input;
    let mut ui = Ui::default();
    ui.prompt.set("界");
    let paste = |ui: &mut Ui| {
        ui.prompt
            .attach(image::RgbaImage::new(12, 8))
            .expect("paste")
    };
    paste(&mut ui);
    key(&mut ui, KeyCode::Left);
    paste(&mut ui);
    ui.input(InputEvent::Paste(" vs ".into()));
    key(&mut ui, KeyCode::Right);
    ui.input(InputEvent::Paste("?".into()));
    let text = "界[Image 2] vs [Image 1]?";
    assert!(snapshot(&mut ui, 60, 16).contains("[Image 2] vs [Image 1]?"));
    assert!(matches!(
        ui.handle(
            InputEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            false
        ),
        Input::None
    ));
    assert_eq!(ui.prompt.photos.len(), 2);
    assert!(
        matches!(ui.input(InputEvent::Key(KeyEvent::new(KeyCode::Enter,KeyModifiers::NONE))),Input::Submit(s) if s==text)
    );
    let images = ui.prompt.take_photos(text);
    assert_eq!(
        (images[0].0, images[1].0),
        ("界[Image 2]".len(), text.len() - 1)
    );
    assert!(images[0].1.starts_with("data:image/png;base64,iVBOR"));
    ui.prompt.set("[Image 1]");
    paste(&mut ui);
    assert_eq!(ui.prompt.photos[0].label, "[Image 2]");
    key(&mut ui, KeyCode::Backspace);
    assert!(ui.prompt.photos.is_empty());
    assert_eq!(ui.prompt.area.lines(), ["[Image 1]"]);
}

#[test]
fn paste_previews_use_sixel_only_when_supported_and_fit_the_composer() {
    use crate::ui::host::ImageTarget;
    use ratatui_image::picker::{Picker, ProtocolType};
    let mut ui = Ui::default();
    ui.prompt
        .attach(image::RgbaImage::from_pixel(
            64,
            32,
            image::Rgba([40, 100, 200, 255]),
        ))
        .expect("paste");
    let mut picker = Picker::halfblocks();
    ui.feed.configure_images(
        Some(ImageTarget::Console(picker.clone())),
        std::path::Path::new("."),
        true,
    );
    let plain = snapshot(&mut ui, 80, 24);
    assert!(plain.contains("[Image 1]"));
    assert_eq!(plain.matches("Image 1").count(), 1);
    picker.set_protocol_type(ProtocolType::Sixel);
    ui.feed.configure_images(
        Some(ImageTarget::Console(picker)),
        std::path::Path::new("."),
        true,
    );
    let paint = |ui: &mut Ui, width, height| {
        let mut term = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        let mut f = term.get_frame();
        ui.render(&mut f, None);
        ui.paint_photos(&mut f, &mut crate::ui::host::Graphics::default());
        f.buffer_mut()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
    };
    let preview = paint(&mut ui, 80, 24);
    assert!(preview.contains("\x1bP") && preview.contains("[Image 1]"));
    assert!(!paint(&mut ui, 48, 10).contains("\x1bP"));
    key(&mut ui, KeyCode::Backspace);
    assert!(!paint(&mut ui, 80, 24).contains("\x1bP"));
}
