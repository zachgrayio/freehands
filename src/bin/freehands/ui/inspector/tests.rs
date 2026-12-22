use super::*;
use crossterm::event::{Event, KeyCode as Key, KeyModifiers, MouseButton, MouseEventKind as Mouse};

use freehands::session::{Mode, Session};
#[tokio::test]
async fn context_and_edits_open_at_the_bottom_but_keep_selection_on_refresh() {
    let mut view = Inspector::default();
    for tab in [Tab::Context, Tab::Edits] {
        view.open(tab, true);
        for expected in [29, 28] {
            view.loading.spawn(async {
                let mut page = Page::new("test".into());
                page.rows = (0..30)
                    .map(|i| Row::new(i.to_string(), String::new()))
                    .collect();
                Ok(page)
            });
            view.loaded().await;
            view.draw(
                (80, 12),
                crate::ui::shared::theme::Theme::default().palette(),
            );
            assert_eq!(view.selected, expected);
            assert_eq!(view.top + usize::from(view.list.height), 30);
            view.input(Event::Key(Key::Up.into()));
        }
    }
}

#[test]
fn panes_copy_only_their_own_text_and_f2_switches_to_json() {
    use crossterm::event::{KeyEvent, MouseEvent};
    let mut view = Inspector::default();
    view.open(Tab::Trace, false);
    let mut row = Row::new("Label", "let a = 1;;\n界b".into()).code("let a = 1;;", "ml");
    row.record(&serde_json::json!({"command":"let a = 1;;","result":"界b"}));
    view.page.rows.push(row);
    let p = crate::ui::shared::theme::Theme::Light.palette();
    let draw = |view: &mut Inspector| view.draw((80, 16), p);
    draw(&mut view);
    let (x, y) = (view.body.x, view.body.y);
    let mouse = |kind, column, row| {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    };
    let left = MouseButton::Left;
    view.input(mouse(Mouse::Down(left), x, y));
    view.input(mouse(Mouse::Drag(left), x + 2, y + 1));
    let buf = draw(&mut view);
    assert_eq!(buf[(x, y)].bg, p.accent);
    assert_ne!(buf[(x - 1, y)].bg, p.accent);
    view.input(mouse(Mouse::Up(left), x + 2, y + 1));
    draw(&mut view);
    assert_eq!(view.interaction.clipboard, "let a = 1;;\n界b");
    view.input(mouse(Mouse::Down(left), 0, y));
    view.input(mouse(Mouse::Up(left), x + 5, y));
    draw(&mut view);
    assert_eq!(view.interaction.clipboard, "Label");
    let copy = Event::Key(KeyEvent::new(Key::Char('c'), KeyModifiers::CONTROL));
    view.input(copy.clone());
    assert_eq!(view.interaction.clipboard, "let a = 1;;");
    view.input(Event::Key(Key::F(2).into()));
    assert_eq!(draw(&mut view)[(x, y)].symbol(), "{");
    view.input(copy);
    assert!(view.interaction.clipboard.contains("command"));
}
#[test]
fn code_view_labels_active_language_and_completes_only_its_keywords() {
    use freehands::shell::{NotebookView, ToolMode};
    let mut view = Inspector::default();
    for (mode, prefix, expected) in [
        (
            "starlark".parse::<ToolMode>().expect("provider ID"),
            "json.de",
            "json.decode",
        ),
        (
            "ocaml".parse::<ToolMode>().expect("provider ID"),
            "Json.fr",
            "Json.from_string",
        ),
        (
            "sql".parse::<ToolMode>().expect("provider ID"),
            "SEL",
            "SELECT",
        ),
        ("bash".parse::<ToolMode>().expect("provider ID"), "", ""),
    ] {
        view.open(Tab::Notebook, mode.is_notebook());
        view.attach(NotebookView::empty(mode));
        if mode.is_notebook() {
            view.enter_notebook(Default::default(), false);
            view.input(Event::Paste(prefix.into()));
            view.input(Event::Key(Key::Tab.into()));
            assert_eq!(view.field.lines(), &[expected]);
        }
        let buf = view.draw(
            (100, 32),
            crate::ui::shared::theme::Theme::default().palette(),
        );
        let text: String = buf.content.iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains(mode.label()), "{text}");
    }
}

#[test]
fn live_notebook_cannot_edit_or_run_the_idle_draft() {
    let mut view = Inspector::default();
    view.open(Tab::Notebook, true);
    view.enter_notebook(Default::default(), false);
    view.input(Event::Paste("41+1;;".into()));
    view.view_only = true;
    let run = Event::Key(crossterm::event::KeyEvent::new(
        Key::Enter,
        KeyModifiers::CONTROL,
    ));
    assert!(view.input(Event::Paste("oops".into())).is_none());
    assert!(view.input(run.clone()).is_none());
    view.unlock();
    assert!(matches!(view.input(run), Some(Intent::Send(Command::Eval(code))) if code == "41+1;;"));
}

#[test]
fn repl_edits_multiline_input_and_retains_failed_drafts() {
    let mut view = Inspector::default();
    view.open(Tab::Notebook, true);
    view.enter_notebook(Default::default(), false);
    let p = crate::ui::shared::theme::Theme::Light.palette();
    for size in [(1, 1), (20, 5), (100, 28)] {
        view.draw(size, p);
    }
    view.input(Event::Paste("let n =".into()));
    view.input(Event::Key(Key::Enter.into()));
    view.input(Event::Paste("42;;".into()));
    view.input(Event::Key(Key::Up.into()));
    assert_eq!(view.field.cursor().0, 0);
    let buf = view.draw((100, 28), p);
    let cell = buf
        .content
        .iter()
        .find(|c| c.symbol() == "╭")
        .expect("composer border");
    assert_eq!(cell.fg, p.edge);
    let run = Event::Key(crossterm::event::KeyEvent::new(
        Key::Enter,
        KeyModifiers::CONTROL,
    ));
    assert!(
        matches!(view.input(run),Some(Intent::Send(Command::Eval(code))) if code=="let n =\n42;;")
    );
    view.complete(Err(anyhow::anyhow!("error")), true);
    view.complete(Ok("Popped".into()), false);
    assert_eq!(view.field.lines(), &["let n =", "42;;"]);
    view.complete(Ok(String::new()), true);
    assert_eq!(view.field.lines(), &[""]);
}

#[test]
fn journal_syntax_uses_legacy_trailers_only_without_an_explicit_mode() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let session = Session::open(
        tmp.path(),
        tmp.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    std::fs::create_dir_all(&session.dir)?;
    std::fs::write(
        session.dir.join("journal.jsonl"),
        r#"{"role":"tool","command":"ls","output":"files","edits":{}}
{"role":"tool","command":"1;;","output":"[cell 0]","edits":{}}
{"role":"tool","command":"echo","output":"[cell 0]","tool":"bash","edits":{}}
"#,
    )?;
    let history = data::session(
        &session.dir,
        &session.meta,
        Tab::Notebook,
        String::new(),
        Some("ocaml".parse().expect("mode")),
    )?;
    assert_eq!(history.rows.len(), 1);
    assert!(history.rows[0].body.contains("1;;"));
    for tab in [Tab::Edits, Tab::Trace] {
        let page = data::session(&session.dir, &session.meta, tab, String::new(), None)?;
        let langs: Vec<_> = page
            .rows
            .iter()
            .filter_map(|row| row.code.as_ref().map(|(_, lang)| *lang))
            .collect();
        assert_eq!(langs, ["sh", "ml", "sh"]);
    }
    Ok(())
}

#[test]
fn history_tracks_stack_operations_and_restarts() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let session = Session::open(
        tmp.path(),
        tmp.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    let rows = [
        ("let x=1;;", "[new notebook 0]"),
        ("stack", "[cell 0]"),
        ("x true;;", "[cell 1]"),
        ("pop", "[cell 0]"),
        ("2;;", "[cell 0]"),
        ("3;;", "[new notebook 0]"),
    ];
    let log = rows.map(|(cmd,status)|serde_json::json!({"role":"tool","command":cmd,"text":"test","output":format!("result\n{status}")}).to_string()).join("\n");
    std::fs::create_dir_all(&session.dir)?;
    std::fs::write(session.dir.join("journal.jsonl"), log)?;
    let page = data::session(
        &session.dir,
        &session.meta,
        Tab::Notebook,
        String::new(),
        None,
    )?;
    let expected = [
        "R1  [1]",
        "R1  Stack",
        "R1  Error",
        "R1  Pop [1]",
        "R1  [1]",
        "R2  [1]",
    ];
    assert_eq!(page.rows.len(), expected.len());
    for (row, prefix) in page.rows.iter().zip(expected) {
        assert!(row.label.starts_with(prefix), "{}", row.label);
        assert!(row.body.ends_with("result"));
    }
    Ok(())
}

#[test]
fn split_drag_and_single_step_navigation_preserve_repl_draft() {
    use crossterm::event::{KeyEvent, KeyEventKind, MouseEvent};
    let mut view = Inspector::default();
    view.open(Tab::Notebook, true);
    view.enter_notebook(Default::default(), false);
    view.input(Event::Paste("let n = 1;;".into()));
    assert!(matches!(
        view.input(Event::Key(Key::F(6).into())),
        Some(Intent::Refresh)
    ));
    assert!(view.book.history);
    view.page.rows = (0..8)
        .map(|i| Row::new(i.to_string(), "line\n".repeat(50)))
        .collect();
    let palette = crate::ui::shared::theme::Theme::default().palette();
    view.draw((101, 24), palette);
    let mouse = |kind, column| {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row: 3,
            modifiers: KeyModifiers::NONE,
        })
    };
    view.input(Event::Paste("ignored while in History".into()));
    view.input(mouse(Mouse::ScrollDown, 2));
    assert_eq!(view.selected, 1);
    view.input(Event::Key(Key::Down.into()));
    view.input(Event::Key(KeyEvent::new_with_kind(
        Key::Down,
        KeyModifiers::NONE,
        KeyEventKind::Release,
    )));
    assert_eq!(view.selected, 2);
    view.input(Event::Key(Key::Up.into()));
    assert_eq!(view.selected, 1);
    view.input(mouse(Mouse::ScrollUp, 2));
    assert_eq!(view.selected, 0);
    assert_eq!(view.field.lines(), &["let n = 1;;"]);
    view.input(mouse(Mouse::ScrollDown, 95));
    assert_eq!(view.scroll, 1);
    let left = MouseButton::Left;
    view.input(mouse(Mouse::Down(left), view.divider.x));
    view.input(mouse(Mouse::Drag(left), 65));
    view.draw((101, 24), palette);
    assert_eq!(view.divider.x, 65);
    view.input(mouse(Mouse::Drag(left), 20));
    view.input(mouse(Mouse::Up(left), 20));
    view.input(mouse(Mouse::Drag(left), 85));
    view.draw((201, 24), palette);
    assert_eq!(view.divider.x, 40);
    assert_eq!(view.scroll, 1);
}

#[test]
fn outbox_is_a_live_read_only_projection_even_with_ocaml_enabled() {
    use freehands::peer::{Peer, PeerView};
    let mut feed = PeerView {
        local: Peer {
            id: "self".into(),
            ..Default::default()
        },
        own: "**Current plan**".into(),
        peers: vec![Peer {
            id: "12345678".into(),
            instance: "other".into(),
            markdown: "Remote plan".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut browser = Inspector::default();
    browser.open(Tab::Outbox, true);
    browser.load(Path::new(""), None, String::new, || Some(feed.clone()));
    browser.draw(
        (100, 24),
        crate::ui::shared::theme::Theme::default().palette(),
    );
    assert!(!browser.live_notebook && browser.action.is_empty());
    for event in [
        Event::Paste("replace".into()),
        Event::Key(Key::Char('x').into()),
        Event::Key(Key::Delete.into()),
        Event::Key(Key::Enter.into()),
        Event::Key(crossterm::event::KeyEvent::new(
            Key::Enter,
            KeyModifiers::CONTROL,
        )),
    ] {
        assert!(browser.input(event).is_none());
    }
    assert!(!browser.confirm && !browser.pending);
    assert_eq!(browser.page.rows[0].label, "All participants");
    browser.input(Event::Key(Key::Down.into()));
    browser.input(Event::Key(Key::Down.into()));
    feed.peers[0].phase = "Updated".into();
    browser.load(Path::new(""), None, String::new, || Some(feed));
    assert!(
        browser.page.rows[browser.selected]
            .label
            .contains("Updated")
    );
    assert!(matches!(browser.link(), Link::None));
}

#[tokio::test]
async fn context_requires_confirmation_and_keeps_a_read_only_prefix() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut s = Session::open(
        tmp.path(),
        tmp.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    s.push(freehands::session::message("user", "test"));
    s.save().await?;
    let mut view = Inspector {
        page: transcript::context(&s.dir, &s.meta, "instructions".into())?,
        ..Default::default()
    };
    let palette = crate::ui::shared::theme::Theme::default().palette();
    for size in [(1, 1), (10, 4), (120, 30)] {
        view.draw(size, palette);
    }
    let key = |k: Key| Event::Key(k.into());
    assert!(view.input(key(Key::Delete)).is_none() && !view.confirm);
    view.input(key(Key::Down));
    assert!(view.input(key(Key::Delete)).is_none() && view.confirm);
    assert!(view.input(key(Key::Esc)).is_none() && !view.confirm);
    view.input(key(Key::Delete));
    assert!(matches!(
        view.input(key(Key::Char('y'))),
        Some(Intent::Send(Command::Delete(0, _)))
    ));
    Ok(())
}
#[tokio::test]
async fn saved_inspectors_group_by_session_and_link_to_turns() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut s = Session::open(
        tmp.path(),
        tmp.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        None,
    )?;
    s.save().await?;
    let empty = data::processes(tmp.path(), data::Cache::default())?;
    assert!(empty.roots.is_empty());
    s.journal("user", "first").await?;
    s.journal("assistant", "reply").await?;
    s.journal("user", "second").await?;
    freehands::session::journal::record_diff(
        "diff",
        &s,
        "Change".into(),
        Arc::new("+++ b/src/main.rs\n+line".into()),
        Default::default(),
    )
    .await?;
    let page = data::session(&s.dir, &s.meta, Tab::Edits, String::new(), None)?;
    assert!(matches!(page.rows[0].link, Link::Turn(2)));
    assert!(page.rows[0].label.contains("src/main.rs"));
    s.log(
        "resources",
        serde_json::json!({"output_file":"a","cpu":2.4,"ram":5.6}),
    )
    .await?;
    s.log("tool_call",serde_json::json!({"output_file":"a","command":"echo hello","duration_s":1.2,"exit_code":0})).await?;
    let page = data::processes(tmp.path(), empty.processes)?;
    assert_eq!(page.roots.len(), 1);
    let job = &page.roots[0].children[0];
    assert_eq!(job.session, s.meta.id);
    assert_eq!(job.cpu, Some(2.4));
    assert_eq!(job.label, "echo hello");
    let next = data::processes(tmp.path(), page.processes)?;
    assert!(Arc::ptr_eq(job, &next.roots[0].children[0]));
    s.log("notebook_job",serde_json::json!({"output_file":"b","command":"OCaml job 1 · cargo","cpu":3.5,"ram":1.5,"exit_code":124})).await?;
    let saved = data::processes(tmp.path(), next.processes)?;
    let background = &saved.roots[0].children[0];
    assert_eq!(background.label, "OCaml job 1 · cargo");
    assert_eq!(background.cpu, Some(3.5));
    assert_eq!(
        data::session(&s.dir, &s.meta, Tab::Trace, String::new(), None)?
            .rows
            .len(),
        7
    );
    Ok(())
}
