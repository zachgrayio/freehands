use super::*;
use freehands::shell::ToolMode;

fn foreground(ui: &mut Ui, needle: &str) -> Color {
    let mut t = Terminal::new(TestBackend::new(96, 42)).expect("terminal");
    t.draw(|f| ui.render(f, None)).expect("render");
    for row in t.backend().buffer().content.chunks(96) {
        let line: String = row.iter().map(|c| c.symbol()).collect();
        if let Some((before, _)) = line.split_once(needle) {
            return row[before.chars().count()].fg;
        }
    }
    panic!("missing {needle}")
}

#[test]
fn notebook_click_reveals_highlighted_source_and_preserves_indentation() {
    let mut ui = Ui::default();
    ui.event(Update::Tool {
        resources: tokio::sync::watch::channel((None, None)).1,
        tool: "ocaml".parse::<ToolMode>().expect("provider ID"),
        id: "first".into(),
        title: "Check a path".into(),
        command: "let path =\n  \"foo.md\"\n\nin\n  read path;;\x1b]52;c;secret\x07".into(),
    });
    let closed = snapshot(&mut ui, 96, 42);
    assert!(closed.contains("▸ let path =…") && !closed.contains("foo.md"));
    assert_eq!(foreground(&mut ui, "let path"), ui.theme.palette().muted);
    click(&mut ui, &closed, "▸ let path");
    let open = snapshot(&mut ui, 96, 42);
    assert!(open.contains("▾ let path =") && open.contains("│        \"foo.md\""));
    assert!(open.contains("read path;;") && !open.contains("Show all") && !open.contains("secret"));
    assert_ne!(
        foreground(&mut ui, "let path"),
        foreground(&mut ui, "foo.md")
    );
    ui.event(Update::ToolResult {
        processes: Default::default(),
        output_file: None,
        id: "first".into(),
        summary: "Check a path".into(),
        output: "text".into(),
    });
    let done = snapshot(&mut ui, 96, 42);
    assert!(done.contains("▾ let path") && done.contains("Output"));
    click(&mut ui, &done, "▾ let path");
    let finished = snapshot(&mut ui, 96, 42);
    assert!(finished.contains("│  Check a path"));
    assert!(finished.contains("exit not recorded") && finished.contains("▸ let path =…"));
}

#[test]
fn notebook_replay_shows_chevrons_and_formats_recorded_cells_only_when_expanded()
-> anyhow::Result<()> {
    let mut ui = Ui::default();
    let dir = tempfile::tempdir()?;
    let code = r#"Sys.readdir "." |> Array.to_list |> List.sort String.compare |> List.iter print_endline;;"#;
    let rows = [
        serde_json::json!({"role":"tool","text":"List files","tool":"ocaml","command":code,"output":"[new notebook 0]"}),
        serde_json::json!({"role":"tool","text":"List helpers","tool":"ocaml","command":"stack","output":"#1"}),
        serde_json::json!({"role":"tool","text":"Undo cell","tool":"ocaml","command":"pop","output":"removed"}),
        serde_json::json!({"role":"tool","text":"Check files","command":"ls","output":"[exit 0]"}),
        serde_json::json!({"role":"tool","text":"Current directory","command":"pwd"}),
        serde_json::json!({"role":"tool","text":"Check status","command":"git status"}),
    ];
    std::fs::write(
        dir.path().join("journal.jsonl"),
        rows.map(|row| row.to_string()).join("\n"),
    )?;
    crate::ui::chat::history::replay(&mut ui.feed, dir.path(), &Default::default())?;
    let closed = snapshot(&mut ui, 96, 42);
    assert!(closed.contains("▸ Tasks (6)") && !closed.contains("Sys.readdir"));
    click(&mut ui, &closed, "▸ Tasks (6)");
    let closed = snapshot(&mut ui, 96, 42);
    for label in ["▸ Sys.readdir", "▸ stack", "▸ pop", "▸ ls"] {
        assert!(closed.contains(label), "{label}");
    }
    click(&mut ui, &closed, "▸ Sys.readdir");
    let open = snapshot(&mut ui, 96, 42);
    assert!(open.contains("▾ Sys.readdir") && !open.contains("Show all"));
    assert!(open.contains("|> Array.to_list"));
    assert_ne!(foreground(&mut ui, "Sys.readdir"), ui.theme.palette().muted);
    Ok(())
}

#[test]
fn notebook_auto_interleaves_in_submission_order_and_keeps_classic_folds() {
    let mut ui = Ui::default();
    ui.toggle_notebook();
    for lang in ["sql", "javascript", "bash"] {
        let mode = lang.parse::<ToolMode>().expect("provider");
        ui.notebook
            .views
            .push(freehands::shell::NotebookView::empty(mode));
        ui.event(Update::Tool {
            resources: tokio::sync::watch::channel((None, None)).1,
            tool: mode,
            id: lang.into(),
            title: format!("Check {lang}"),
            command: "same command".into(),
        });
    }
    for (lang, tag) in [("javascript", "inspect"), ("bash", "eval"), ("sql", "cell")] {
        ui.event(Update::ToolResult {
            processes: Default::default(),
            output_file: None,
            id: lang.into(),
            summary: format!("Check {lang} · exit 0 · 0.1s"),
            output: format!("{lang} result\n[{tag} 0]"),
        });
    }
    ui.feed.finish_tasks();
    let s = snapshot(&mut ui, 120, 38);
    assert!(s.contains("Environment") && s.contains("stateless") && s.contains("isolated"));
    assert!(!s.contains("Tasks") && !s.contains("[cell") && !s.contains("[inspect"));
    assert!(!s.contains("same command") && !s.contains("sql result"));
    assert_eq!(s.matches('▸').count(), 3);
    for lang in ["sql", "javascript", "bash"] {
        let s = snapshot(&mut ui, 120, 38);
        click(&mut ui, &s, &format!("Check {lang}"));
    }
    let s = snapshot(&mut ui, 120, 38);
    assert!(s.find("sql result").expect("sql") < s.find("javascript result").expect("js"));
    assert_eq!(s.matches("same command").count(), 3);
    click(&mut ui, &s, "Check sql");
    let s = snapshot(&mut ui, 120, 38);
    assert!(!s.contains("sql result"));
    click(&mut ui, &s, "Cells");
    let s = snapshot(&mut ui, 120, 38);
    let (y, x) = s
        .lines()
        .enumerate()
        .find_map(|(y, l)| {
            l.rfind("Check sql")
                .filter(|&x| x > 80)
                .map(|x| (y, l[..x].chars().count()))
        })
        .expect("outline");
    mouse(&mut ui, MouseEventKind::Down(Left), x as u16, y as u16);
    assert!(snapshot(&mut ui, 120, 38).contains("sql result"));
    ui.toggle_notebook();
    let s = snapshot(&mut ui, 120, 38);
    assert!(s.contains("▸ Tasks (3)") && !s.contains("sql result"));
}

#[test]
fn notebook_split_restores_after_snap_and_narrow_overlay() {
    let mut ui = sample();
    ui.toggle_notebook();
    let screen = snapshot(&mut ui, 120, 32);
    let (y, x) = screen
        .lines()
        .enumerate()
        .find_map(|(y, l)| {
            l.split_once('┊')
                .map(|(a, _)| (y as u16, a.chars().count() as u16))
        })
        .expect("handle");
    assert_eq!(120 - x, 30, "sidebar width including divider");
    assert!(!screen.contains("F7") && !screen.contains("F8"));
    for code in [KeyCode::F(7), KeyCode::F(8)] {
        key(&mut ui, code);
        assert_eq!(snapshot(&mut ui, 120, 32), screen);
    }
    mouse(&mut ui, MouseEventKind::Down(Left), x, y);
    mouse(&mut ui, MouseEventKind::Drag(Left), x - 5, y);
    mouse(&mut ui, MouseEventKind::Up(Left), x - 5, y);
    let wide = snapshot(&mut ui, 120, 32);
    assert_ne!(screen, wide);
    mouse(&mut ui, MouseEventKind::Down(Left), x - 5, y);
    mouse(&mut ui, MouseEventKind::Drag(Left), 118, y);
    let closed = snapshot(&mut ui, 120, 32);
    mouse(&mut ui, MouseEventKind::Up(Left), 118, y);
    assert!(!closed.contains("Environment"));
    click(&mut ui, &closed, "‹");
    assert_eq!(snapshot(&mut ui, 120, 32), wide);
    let small = snapshot(&mut ui, 68, 32);
    assert!(!small.contains("Environment"));
    click(&mut ui, &small, "‹");
    assert!(snapshot(&mut ui, 68, 32).contains("Environment"));
    assert_eq!(snapshot(&mut ui, 120, 32), wide);
}

#[test]
fn notebook_composer_keeps_ask_and_each_provider_separate() {
    use crate::ui::chat::prompt::Input;
    let mut ui = Ui::default();
    ui.prompt.set("ask draft");
    ui.toggle_notebook();
    let views: Vec<_> = ["sql", "bash", "javascript"]
        .into_iter()
        .map(|id| freehands::shell::NotebookView::empty(id.parse().expect("provider")))
        .collect();
    ui.notebook.composer.refresh(&views, true);
    let s = snapshot(&mut ui, 110, 36);
    assert!(s.contains("↑ Send"));
    click(&mut ui, &s, "Ask ▾");
    let s = snapshot(&mut ui, 110, 36);
    assert!(s.contains("Ask the agent"));
    click(&mut ui, &s, "SQL");
    let s = snapshot(&mut ui, 110, 36);
    assert!(s.contains(&format!("{} ▾", views[0].mode().label())) && s.contains("Run cell"));
    assert!(!s.contains("↑ Send"));
    ui.input(InputEvent::Paste("SELECT 42".into()));
    assert!(matches!(
        ui.input(InputEvent::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        ))),
        Input::RunCell
    ));
    let run = InputEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL));
    assert!(matches!(ui.handle(run.clone(), false), Input::None));
    assert!(matches!(ui.input(run), Input::RunCell));
    let s = snapshot(&mut ui, 110, 36);
    click(&mut ui, &s, &format!("{} ▾", views[0].mode().label()));
    let s = snapshot(&mut ui, 110, 36);
    click(&mut ui, &s, views[1].mode().label());
    ui.input(InputEvent::Paste("echo test".into()));
    let s = snapshot(&mut ui, 110, 36);
    assert!(s.contains("echo test") && !s.contains("SELECT 42"));
    key(&mut ui, KeyCode::Esc);
    assert!(snapshot(&mut ui, 110, 36).contains("ask draft"));
    ui.input(InputEvent::Key(KeyEvent::new(
        KeyCode::Down,
        KeyModifiers::ALT,
    )));
    key(&mut ui, KeyCode::Down);
    key(&mut ui, KeyCode::Enter);
    assert!(snapshot(&mut ui, 110, 36).contains("SELECT 42"));
    ui.notebook.composer.refresh(&views[1..], true);
    assert!(!ui.notebook.composer.active());
    ui.input(InputEvent::Key(KeyEvent::new(
        KeyCode::Down,
        KeyModifiers::ALT,
    )));
    key(&mut ui, KeyCode::Down);
    key(&mut ui, KeyCode::Enter);
    assert!(snapshot(&mut ui, 110, 36).contains("echo test"));
}

#[test]
fn notebook_long_result_and_source_expand_independently_across_resizes() {
    let mut ui = Ui::default();
    ui.toggle_notebook();
    ui.feed.tool(
        "Read data",
        &format!("{}last source", "source\n".repeat(12)),
    );
    ui.feed.tool_result(
        "Read data · exit 1 · 0.4s",
        &format!("{}last result\n[cell 1]", "data\n".repeat(12)),
    );
    let s = snapshot(&mut ui, 130, 50);
    assert!(s.contains("error") && !s.contains("last source") && !s.contains("last result"));
    assert!(!s.contains("Show all output"));
    click(&mut ui, &s, "Read data");
    let s = snapshot(&mut ui, 130, 50);
    click(&mut ui, &s, "Show all output");
    let s = snapshot(&mut ui, 100, 50);
    assert!(!s.contains("last source") && s.contains("last result"));
    click(&mut ui, &s, "Show all code");
    let s = snapshot(&mut ui, 100, 50);
    assert!(s.contains("last source") && s.contains("last result"));
    for w in [2, 12, 26, 58, 88, 89, 120] {
        let s = snapshot(&mut ui, w, 17);
        if s.contains('‹') {
            click(&mut ui, &s, "‹");
        }
        snapshot(&mut ui, w, 17);
    }
}

#[tokio::test]
async fn notebook_chat_checks_before_running_and_offers_ghost_completions() {
    use crate::ui::chat::prompt::Input;
    let mut ui = Ui {
        theme: Theme::Slate,
        ..Default::default()
    };
    ui.toggle_notebook();
    let mode = "javascript".parse::<ToolMode>().expect("provider");
    let view = freehands::shell::NotebookView::empty(mode);
    ui.notebook.composer.refresh(&[view], true);
    let send = |ui: &mut Ui, k, mods| ui.input(InputEvent::Key(KeyEvent::new(k, mods)));
    let draw = |ui: &mut Ui| {
        let mut t = Terminal::new(TestBackend::new(104, 32)).expect("terminal");
        t.draw(|f| ui.render(f, None)).expect("render");
        t.backend().buffer().clone()
    };
    let border = |b: &Buffer| {
        b.content
            .iter()
            .find(|c| c.symbol() == "╭")
            .expect("border")
            .fg
    };
    let p = ui.theme.palette();
    send(&mut ui, KeyCode::Down, KeyModifiers::ALT);
    key(&mut ui, KeyCode::Down);
    key(&mut ui, KeyCode::Enter);
    ui.input(InputEvent::Paste("JSON.str".into()));
    let b = draw(&mut ui);
    let word = b
        .content
        .windows(14)
        .find(|line| line.iter().map(|c| c.symbol()).collect::<String>() == "JSON.stringify")
        .expect("inline ghost text");
    assert_eq!(word[8].fg, p.muted);
    assert_eq!(
        ui.notebook.composer.field().expect("editor").lines(),
        ["JSON.str"]
    );
    key(&mut ui, KeyCode::Tab);
    assert_eq!(
        ui.notebook.composer.field().expect("editor").lines(),
        ["JSON.stringify"]
    );
    ui.input(InputEvent::Paste("(".into()));
    assert!(matches!(
        send(&mut ui, KeyCode::Enter, KeyModifiers::NONE),
        Input::None
    ));
    assert_eq!(border(&draw(&mut ui)), p.muted);
    assert!(matches!(ui.notebook.composer.checked().await, Input::None));
    assert_eq!(border(&draw(&mut ui)), p.error);
    assert!(snapshot(&mut ui, 104, 32).contains("Ctrl+Enter force"));
    assert!(matches!(
        send(&mut ui, KeyCode::Enter, KeyModifiers::NONE),
        Input::None
    ));
    assert!(matches!(
        send(&mut ui, KeyCode::Enter, KeyModifiers::CONTROL),
        Input::RunCell
    ));
    ui.input(InputEvent::Paste("42)".into()));
    assert!(matches!(
        send(&mut ui, KeyCode::Enter, KeyModifiers::NONE),
        Input::None
    ));
    assert!(matches!(
        ui.notebook.composer.checked().await,
        Input::RunCell
    ));
    assert_eq!(border(&draw(&mut ui)), p.good);
    let mut busy = Terminal::new(TestBackend::new(104, 32)).expect("terminal");
    busy.draw(|f| {
        ui.render(
            f,
            Some(Activity {
                start: Instant::now(),
                control: None,
            }),
        )
    })
    .expect("render");
    assert_eq!(border(busy.backend().buffer()), p.good);
    assert!(matches!(
        send(&mut ui, KeyCode::Enter, KeyModifiers::NONE),
        Input::RunCell
    ));
    send(&mut ui, KeyCode::Enter, KeyModifiers::SHIFT);
    assert_eq!(
        ui.notebook.composer.field().expect("editor").lines().len(),
        2
    );
    send(&mut ui, KeyCode::Enter, KeyModifiers::NONE);
    ui.input(InputEvent::Paste("42".into()));
    draw(&mut ui);
    assert!(matches!(ui.notebook.composer.checked().await, Input::None));
    assert_eq!(border(&draw(&mut ui)), p.good);
}

#[test]
fn notebook_cpu_ram_and_processes_stay_with_the_matching_cell() {
    use freehands::shell::{ProcessInfo, ProcessReport};
    let mut ui = Ui::default();
    ui.toggle_notebook();
    let (tx, rx) = tokio::sync::watch::channel((Some(7.0), Some(0.02)));
    ui.feed.start_tool(
        "first".into(),
        "Check project",
        "run()",
        "javascript".parse().expect("provider"),
        Some(rx),
    );
    ui.feed.start_tool(
        "second".into(),
        "Other call",
        "run()",
        "javascript".parse().expect("provider"),
        None,
    );
    let live = snapshot(&mut ui, 134, 36);
    assert!(
        live.contains("CPU ")
            && live.contains("7.0%")
            && live.contains("RAM ")
            && live.contains("0.0%")
            && !live.contains("<0.1%")
    );
    click(&mut ui, &live, "Check project");
    let live = snapshot(&mut ui, 134, 36);
    click(&mut ui, &live, "Other call");
    ui.feed
        .finish_tool("second", "Other call · exit 1 · 0.2s", "error detail");
    let proc = |pid, created, parent, command: &str| {
        let mut info = ProcessInfo::default();
        info.pid = pid;
        info.created = created;
        info.parent = Some(parent);
        info.command = Some(command.into());
        info
    };
    let mut report = ProcessReport::default();
    report.members = vec![
        proc(3, 3, 2, "git status --short"),
        proc(1, 1, 0, "worker"),
        proc(2, 2, 1, "bash -c git"),
        proc(2, 5, 0, "later"),
    ];
    ui.feed.complete_tool(
        "first",
        "Check project · exit 0 · 0.4s",
        "repo clean",
        report,
        None,
    );
    tx.send_replace((Some(99.), None));
    let done = snapshot(&mut ui, 134, 36);
    assert!(
        done.contains("7.0%") && done.contains("▸ Processes (4)") && !done.contains("git status")
    );
    assert_eq!(foreground(&mut ui, "repo clean"), ui.theme.palette().muted);
    assert_eq!(
        foreground(&mut ui, "error detail"),
        ui.theme.palette().error
    );
    let done = snapshot(&mut ui, 134, 36);
    click(&mut ui, &done, "Processes (4)");
    let shown = snapshot(&mut ui, 134, 36);
    assert!(shown.contains("│     └─ 3  git status --short"), "{shown}");
    assert!(shown.find("git status").expect("args") < shown.find("Other call").expect("next"));
    click(&mut ui, &shown, "Check project");
    let folded = snapshot(&mut ui, 134, 36);
    assert!(!folded.contains("git status") && folded.contains("7.0%"));
    click(&mut ui, &folded, "Check project");
    let shown = snapshot(&mut ui, 134, 36);
    click(&mut ui, &shown, "Processes (4)");
    assert_eq!(snapshot(&mut ui, 134, 36), done);
}

#[test]
fn notebook_replay_preserves_process_names_but_not_argument_text() -> anyhow::Result<()> {
    let mut ui = Ui::default();
    ui.toggle_notebook();
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("journal.jsonl"),
        r#"{"role":"tool","text":"List files","tool":"bash","command":"ls","output":"file"}"#,
    )?;
    std::fs::write(
        dir.path().join("events.jsonl"),
        r#"{"kind":"resources","data":{"output_file":"x","cpu":4.0,"ram":0.8,"members":[{"pid":7,"image":"/bin/bash","command":"must not deserialize"}]}}
{"kind":"tool_call","data":{"output_file":"x","command":"ls"}}"#,
    )?;
    crate::ui::chat::history::replay(&mut ui.feed, dir.path(), &Default::default())?;
    let shown = snapshot(&mut ui, 120, 36);
    assert!(!shown.contains("Processes (1)"));
    click(&mut ui, &shown, "List files");
    let shown = snapshot(&mut ui, 120, 36);
    click(&mut ui, &shown, "Processes (1)");
    let shown = snapshot(&mut ui, 120, 36);
    assert!(
        shown.contains("4.0%") && shown.contains("└─ 7  bash") && !shown.contains("deserialize")
    );
    Ok(())
}

#[test]
fn user_cell_label_matches_in_feed_and_outline() {
    let mut ui = Ui::default();
    ui.toggle_notebook();
    let view = freehands::shell::NotebookView::empty("sql".parse().expect("provider"));
    ui.feed.user_start(&view, "SELECT 42", None);
    let s = snapshot(&mut ui, 120, 38);
    click(&mut ui, &s, "Cells");
    let s = snapshot(&mut ui, 120, 38);
    assert_eq!(s.matches("SQL  You").count(), 2, "{s}");
    assert!(s.contains("SELECT 42"), "{s}");
    assert!(!s.contains("User REPL"));
}

#[test]
fn only_user_commands_show_source_and_output_by_default() {
    let mut ui = Ui::default();
    let bash = "bash".parse().expect("provider");
    ui.feed.replay_tool(
        "User REPL · exit 0 · 0.1s",
        "ls -al",
        bash,
        "user-output",
        Default::default(),
    );
    ui.feed.replay_tool(
        "Inspect files · exit 0 · 0.1s",
        "model-command",
        bash,
        "model-output",
        Default::default(),
    );
    ui.feed.finish_tasks();
    let chat = snapshot(&mut ui, 96, 36);
    assert!(
        chat.contains("ls -al") && chat.contains("user-output"),
        "{chat}"
    );
    assert!(!chat.contains("model-command") && !chat.contains("model-output"));
    ui.toggle_notebook();
    let shown = snapshot(&mut ui, 96, 36);
    assert!(
        shown.contains("Bash  You") && shown.contains("ls -al") && shown.contains("user-output"),
        "{shown}"
    );
    assert!(shown.contains("Inspect files"));
    assert!(!shown.contains("model-command") && !shown.contains("model-output"));
    click(&mut ui, &shown, "Bash  You");
    let collapsed = snapshot(&mut ui, 96, 36);
    assert!(!collapsed.contains("ls -al") && !collapsed.contains("user-output"));
}
