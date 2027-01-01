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
        resources: tokio::sync::watch::channel(Default::default()).1,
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
            resources: tokio::sync::watch::channel(Default::default()).1,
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
    assert_eq!(foreground(&mut ui, "0.1s"), ui.theme.palette().muted);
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
    assert!(s.contains("0.4s") && !s.contains("error"));
    assert_eq!(foreground(&mut ui, "0.4s"), ui.theme.palette().error);
    assert!(!s.contains("last source") && !s.contains("last result"));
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
    let mut initial_report = ProcessReport::default();
    initial_report.usage = (Some(7.0), Some(0.02));
    let (tx, rx) = tokio::sync::watch::channel(initial_report);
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
    let mut updated_report = ProcessReport::default();
    updated_report.usage = (Some(99.), None);
    tx.send_replace(updated_report);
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
    assert!(
        shown.contains("│     └─   3  git status --short"),
        "{shown}"
    );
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
        shown.contains("4.0%") && shown.contains("└─   7  bash") && !shown.contains("deserialize")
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
    assert!(s.contains("SQL") && s.matches("You").count() >= 2, "{s}");
    assert!(s.contains("SQL  You"), "{s}");
    assert!(s.contains("SELECT 42"), "{s}");
    assert!(!s.contains("User REPL"));
}

#[test]
fn notebook_header_alignment_stays_fixed_across_digits_and_running_state() {
    use freehands::shell::ProcessReport;
    const BRAILLE: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let mut ui = Ui::default();
    ui.toggle_notebook();
    let ocaml = "ocaml".parse::<ToolMode>().expect("provider");

    let report = |cpu, ram| {
        let mut r = ProcessReport::default();
        r.usage = (Some(cpu), Some(ram));
        r
    };

    // Running cell (no cell number yet, rotating braille indicator)
    let (_tx, rx) = tokio::sync::watch::channel(report(12.3, 4.5));
    ui.feed
        .start_tool("run".into(), "Alpha task", "1;;", ocaml, Some(rx));

    // Finished cells with 1-, 2-, and 3-digit cell numbers and 1-, 2-, and 4-digit durations
    let specs: [(&str, &str, usize, &str, bool); 4] = [
        ("c1", "Beta task", 1, "Beta task · exit 0 · 0.4s", false),
        ("c2", "Gamma task", 12, "Gamma task · exit 0 · 12.3s", false),
        (
            "c3",
            "Delta task",
            123,
            "Delta task · exit 0 · 1234.5s",
            false,
        ),
        ("c4", "Error task", 0, "Error task · exit 1 · 0.2s", true),
    ];
    for (idx, (id, title, number, summary, failed)) in specs.into_iter().enumerate() {
        ui.feed.start_tool(id.into(), title, "1;;", ocaml, None);
        ui.feed.complete_tool(
            id,
            summary,
            if failed { "boom" } else { "ok" },
            report(12.3, 4.5),
            None,
        );
        if number > 0 {
            ui.feed.set_cell_number(idx + 1, number);
        }
    }

    let screen = snapshot(&mut ui, 120, 30);
    let col = |line: &str, needle: &str| {
        let (before, _) = line.split_once(needle).expect("needle in row");
        before.chars().count()
    };
    let rows: Vec<&str> = [
        "Alpha task",
        "Beta task",
        "Gamma task",
        "Delta task",
        "Error task",
    ]
    .into_iter()
    .map(|label| {
        screen
            .lines()
            .find(|line| line.contains(label))
            .unwrap_or_else(|| panic!("missing {label} in:\n{screen}"))
    })
    .collect();

    let cpu_cols: Vec<usize> = rows.iter().map(|r| col(r, "CPU ")).collect();
    let ram_cols: Vec<usize> = rows.iter().map(|r| col(r, "RAM ")).collect();
    let msg_cols: Vec<usize> = [
        "Alpha task",
        "Beta task",
        "Gamma task",
        "Delta task",
        "Error task",
    ]
    .into_iter()
    .zip(&rows)
    .map(|(label, row)| col(row, label))
    .collect();

    assert!(
        cpu_cols.windows(2).all(|w| w[0] == w[1]),
        "CPU column shifted: {cpu_cols:?}\n{screen}"
    );
    assert!(
        ram_cols.windows(2).all(|w| w[0] == w[1]),
        "RAM column shifted: {ram_cols:?}\n{screen}"
    );
    assert!(
        msg_cols.windows(2).all(|w| w[0] == w[1]),
        "message column shifted: {msg_cols:?}\n{screen}"
    );
    let spin_col = msg_cols[0] - 2;
    let running_char = rows[0].chars().nth(spin_col).expect("spinner char");
    assert!(
        BRAILLE.contains(&running_char),
        "expected braille spinner at col {spin_col}, got {running_char:?}\n{screen}"
    );
    for finished in &rows[1..] {
        assert_eq!(
            finished.chars().nth(spin_col),
            Some(' '),
            "finished row should reserve blank spinner column\n{screen}"
        );
    }
    assert!(rows[3].contains("[123]"), "{screen}");
    assert!(rows[3].contains("1234.5s"), "{screen}");
    assert_eq!(col(rows[4], "0.2s"), col(rows[1], "0.4s"), "{screen}");
}

#[test]
fn notebook_live_process_tree_updates_and_shows_metrics_while_running() {
    use freehands::shell::{ProcessInfo, ProcessReport};
    const BRAILLE: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let mut ui = Ui::default();
    ui.toggle_notebook();
    let proc = |pid, created, parent, command: &str, cpu, mib: u64, duration_s, running| {
        let mut info = ProcessInfo::default();
        info.pid = pid;
        info.parent = Some(parent);
        info.created = created;
        info.image = command.into();
        info.command = Some(command.into());
        info.cpu = Some(cpu);
        info.bytes = Some(mib * 1_048_576);
        info.duration_s = Some(duration_s);
        info.running = running;
        info
    };
    let mut initial = ProcessReport::default();
    initial.usage = (Some(15.0), Some(2.5));
    initial.members = vec![
        proc(10, 1, 0, "bash -c build", 0.5, 8, 1.2, true),
        proc(11, 2, 10, "cargo test", 14.5, 128, 1.0, true),
    ];
    let (tx, rx) = tokio::sync::watch::channel(initial);
    ui.feed.start_tool(
        "build".into(),
        "Build project",
        "cargo test",
        "bash".parse().expect("provider"),
        Some(rx),
    );

    let collapsed = snapshot(&mut ui, 120, 30);
    click(&mut ui, &collapsed, "Build project");
    let live_closed = snapshot(&mut ui, 120, 30);
    assert!(
        live_closed.contains("▸ Processes (2) · 2 running"),
        "{live_closed}"
    );
    click(&mut ui, &live_closed, "Processes (2)");
    let live_open = snapshot(&mut ui, 120, 30);
    assert!(
        live_open.contains("▾ Processes (2) · 2 running"),
        "{live_open}"
    );
    let cargo_row = live_open
        .lines()
        .find(|l| l.contains("11  cargo test"))
        .expect("live cargo row");
    assert!(
        cargo_row.contains("CPU 14.5%")
            && cargo_row.contains("RAM 128.0M")
            && cargo_row.contains("   1.0s"),
        "{cargo_row}"
    );
    let cargo_pid_col_running = cargo_row
        .split_once("11  cargo test")
        .expect("pid")
        .0
        .chars()
        .count();
    let cargo_spin = cargo_row
        .chars()
        .nth(cargo_pid_col_running - 2)
        .expect("spinner");
    assert!(
        BRAILLE.contains(&cargo_spin),
        "expected braille spinner on running child process: {cargo_row}"
    );

    // Child 11 exits and child 12 spawns while task is still running.
    let mut updated = ProcessReport::default();
    updated.usage = (Some(22.0), Some(4.0));
    updated.members = vec![
        proc(10, 1, 0, "bash -c build", 0.4, 8, 2.5, true),
        proc(11, 2, 10, "cargo test", 14.5, 128, 1.8, false),
        proc(12, 3, 10, "rustc --test", 21.6, 2048, 0.7, true),
    ];
    tx.send_replace(updated.clone());
    let live_grown = snapshot(&mut ui, 120, 30);
    assert!(
        live_grown.contains("▾ Processes (3) · 2 running"),
        "{live_grown}"
    );
    let cargo_exited = live_grown
        .lines()
        .find(|l| l.contains("11  cargo test"))
        .expect("exited cargo row");
    let cargo_pid_col_exited = cargo_exited
        .split_once("11  cargo test")
        .expect("pid")
        .0
        .chars()
        .count();
    assert_eq!(
        cargo_pid_col_running, cargo_pid_col_exited,
        "PID shifted when process stopped running"
    );
    assert_eq!(
        cargo_exited.chars().nth(cargo_pid_col_exited - 2),
        Some(' '),
        "exited child should clear spinner: {cargo_exited}"
    );
    let rustc_row = live_grown
        .lines()
        .find(|l| l.contains("12  rustc --test"))
        .expect("live rustc row");
    assert!(
        rustc_row.contains("CPU 21.6%")
            && rustc_row.contains("RAM   2.0G")
            && rustc_row.contains("   0.7s"),
        "{rustc_row}"
    );

    // Completing the tool keeps the expanded tree open and clears all spinners.
    let mut final_report = updated;
    for m in &mut final_report.members {
        m.running = false;
    }
    ui.feed.complete_tool(
        "build",
        "Build project · exit 0 · 2.5s",
        "ok",
        final_report,
        None,
    );
    let done = snapshot(&mut ui, 120, 30);
    assert!(done.contains("▾ Processes (3) · sampled"), "{done}");
    assert!(!done.contains("running"), "{done}");
    assert!(
        !done.chars().any(|c| BRAILLE.contains(&c)),
        "finished task should have no spinners:\n{done}"
    );
}

#[test]
fn notebook_replay_shows_saved_process_metrics_without_spinners() -> anyhow::Result<()> {
    const BRAILLE: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let mut ui = Ui::default();
    ui.toggle_notebook();
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("journal.jsonl"),
        r#"{"role":"tool","text":"Compile","tool":"bash","command":"cc","output":"done"}"#,
    )?;
    std::fs::write(
        dir.path().join("events.jsonl"),
        r#"{"kind":"resources","data":{"output_file":"x","cpu":18.0,"ram":1.2,"members":[{"pid":42,"image":"/usr/bin/cc","cpu":17.5,"bytes":67108864,"duration_s":3.4,"running":true}]}}
{"kind":"tool_call","data":{"output_file":"x","command":"cc"}}"#,
    )?;
    crate::ui::chat::history::replay(&mut ui.feed, dir.path(), &Default::default())?;
    let shown = snapshot(&mut ui, 120, 36);
    click(&mut ui, &shown, "Compile");
    let shown = snapshot(&mut ui, 120, 36);
    click(&mut ui, &shown, "Processes (1)");
    let shown = snapshot(&mut ui, 120, 36);
    assert!(
        shown.contains("└─   42  cc")
            && shown.contains("CPU 17.5%")
            && shown.contains("RAM  64.0M")
            && shown.contains("   3.4s"),
        "{shown}"
    );
    assert!(
        !shown.chars().any(|c| BRAILLE.contains(&c)),
        "replayed processes should never show spinners:\n{shown}"
    );
    Ok(())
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
        shown.contains("▾ Bash")
            && shown.contains("You")
            && shown.contains("ls -al")
            && shown.contains("user-output"),
        "{shown}"
    );
    assert!(shown.contains("Inspect files"));
    assert!(!shown.contains("model-command") && !shown.contains("model-output"));
    click(&mut ui, &shown, "▾ Bash");
    let collapsed = snapshot(&mut ui, 96, 36);
    assert!(!collapsed.contains("ls -al") && !collapsed.contains("user-output"));
}

#[test]
fn notebook_width_recovers_saved_commands_and_keeps_the_dock_handle_clear() {
    let mut ui = Ui::default();
    ui.toggle_notebook();
    let command = format!("echo {}END", "x".repeat(210));
    let summary = format!("{} · exit 0 · 0.3s", &command[..120]);
    let bash = "bash".parse::<ToolMode>().expect("provider");
    for _ in 0..24 {
        let mut report = freehands::shell::ProcessReport::default();
        report.usage = (Some(4.0), Some(2.0));
        ui.feed.replay_tool(&summary, &command, bash, "ok", report);
    }
    assert!(!ui.feed.tab_activity().contains("echo"));
    let open = snapshot(&mut ui, 238, 32);
    let row = |screen: &str| {
        screen
            .lines()
            .find(|line| line.contains("echo"))
            .expect("cell")
            .to_owned()
    };
    let narrow = row(&open);
    assert!(narrow.contains(&format!("{}… CPU", "x".repeat(121))));
    click(&mut ui, &open, "┊");
    let closed = snapshot(&mut ui, 238, 32);
    assert_eq!(
        row(&closed).find("CPU").expect("CPU column"),
        narrow.find("CPU").expect("CPU column") + 30
    );
    let handle = closed
        .lines()
        .find(|line| line.contains('‹'))
        .expect("restore handle");
    assert!(
        handle.contains("… CPU") && handle.contains("0.3s ‹"),
        "{handle}"
    );
    let full = snapshot(&mut ui, 320, 32);
    let wide = row(&full);
    assert!(wide.contains(&command) && !wide.contains('…'));
    click(&mut ui, &full, "‹");
    assert_eq!(row(&snapshot(&mut ui, 238, 32)), narrow);
}
