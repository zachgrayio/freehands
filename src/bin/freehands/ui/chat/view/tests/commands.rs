use super::*;

#[test]
fn click_live_bash_row_and_keep_it_open_as_the_result_arrives() {
    let mut ui = Ui::default();
    ui.feed.user("inspect");
    ui.event(Update::Tool {
        resources: tokio::sync::watch::channel(Default::default()).1,
        tool: "bash"
            .parse::<freehands::shell::ToolMode>()
            .expect("provider ID"),
        id: "first".into(),
        title: "Inspect repo".into(),
        command: "echo hello".into(),
    });
    let before = snapshot(&mut ui, 80, 20);
    let mut rows = before
        .lines()
        .skip_while(|line| !line.contains("Inspect repo"));
    let description = rows.next().expect("description row");
    assert!(rows.next().expect("status row").contains("running…"));
    let call = rows.next().expect("command row");
    assert!(call.contains("▸ echo hello"));
    assert!(
        call.find('▸').expect("command disclosure arrow")
            > description.find("Inspect repo").expect("description text")
    );
    assert!(!before.contains("$ echo hello"));
    click(&mut ui, &before, "▸ echo hello");
    let running = snapshot(&mut ui, 80, 20);
    assert_eq!(running.matches("echo hello").count(), 1);
    assert!(!running.contains("Command") && !running.contains("Show all"));
    assert!(running.contains("running…"));
    ui.event(Update::ToolResult {
        processes: Default::default(),
        output_file: None,
        id: "first".into(),
        summary: "Inspect repo · exit 0".into(),
        output: "\x1b]52;c;secret\x07hello\nlast line".into(),
    });
    ui.event(Update::Tool {
        resources: tokio::sync::watch::channel(Default::default()).1,
        tool: "bash"
            .parse::<freehands::shell::ToolMode>()
            .expect("provider ID"),
        id: "first".into(),
        title: "Second".into(),
        command: "pwd".into(),
    });
    let after = snapshot(&mut ui, 80, 20);
    assert!(!after.contains("last line"));
    click(&mut ui, &after, "▸ Output (2 lines)");
    let after = snapshot(&mut ui, 80, 25);
    assert!(after.contains("last line") && after.contains("▸ pwd"));
    assert!(after.contains("Second") && !after.contains("secret"));
    click(&mut ui, &after, "▾ echo hello");
    let closed = snapshot(&mut ui, 80, 20);
    assert!(!closed.contains("last line") && closed.contains("exit 0"));
}

#[test]
fn command_expands_in_place_independently_of_output_disclosure() {
    use crate::ui::chat::feed::Scroll;
    let mut ui = Ui::default();
    ui.feed.tool(
        "List project files",
        "ls\necho 1\necho 2\necho 3\necho done",
    );
    let closed = snapshot(&mut ui, 80, 24);
    assert!(closed.contains("▸ ls…") && !closed.contains("echo 1"));
    click(&mut ui, &closed, "▸ ls…");
    let running = snapshot(&mut ui, 80, 24);
    assert!(!running.contains("Command") && running.contains("running…"));
    assert!(running.contains("+4 lines · Show all") && !running.contains("echo 1"));
    click(&mut ui, &running, "+4 lines");
    ui.feed.tool_result(
        "List project files · exit 0 · 0.2s",
        &format!("first\nsecond\nthird\n{}last", "more\n".repeat(100)),
    );
    let preview = snapshot(&mut ui, 80, 24);
    assert!(preview.contains("echo done") && !preview.contains("third"));
    assert_eq!(preview.matches("▾ ls").count(), 1);
    assert!(!preview.contains("ls…") && !preview.contains("$ ls"));
    assert!(!preview.contains("more") && !preview.contains("last"));
    assert!(preview.contains("▸ Output (104 lines)"));
    click(&mut ui, &preview, "▸ Output (104 lines)");
    let opened = snapshot(&mut ui, 80, 24);
    assert!(opened.contains("Output") && opened.contains("more"));
    ui.feed.scroll(Scroll::Latest);
    let end = snapshot(&mut ui, 48, 20);
    assert!(end.contains("last"));
    ui.feed.scroll(Scroll::First);
    let top = snapshot(&mut ui, 80, 24);
    click(&mut ui, &top, "▾ Output (104 lines)");
    assert_eq!(snapshot(&mut ui, 80, 24), preview);
    click(&mut ui, &preview, "▾ ls");
    let closed = snapshot(&mut ui, 80, 24);
    click(&mut ui, &closed, "▸ ls…");
    let reset = snapshot(&mut ui, 80, 24);
    assert!(reset.contains("+4 lines") && reset.contains("▸ Output (104 lines)"));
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
        &format!("$ not a command {}tail-marker", "猫".repeat(800)),
    );
    let closed = snapshot(&mut ui, 45, 18);
    assert!(!closed.contains("not a command"));
    click(&mut ui, &closed, "▸ Details");
    let preview = snapshot(&mut ui, 45, 18);
    assert!(!preview.contains("Command") && preview.contains("Output"));
    assert!(!preview.contains("$ not a command"));
    click(&mut ui, &preview, "▸ Output (1 line)");
    let preview = snapshot(&mut ui, 45, 18);
    assert!(preview.contains("$ not a command"));
    assert!(!preview.contains("tail-marker"));
}

#[test]
fn fallback_command_title_occupies_no_row_live_or_after_replay() -> anyhow::Result<()> {
    use crate::ui::chat::history;
    let mut ui = Ui::default();
    let command = "pwd\n  echo   next";
    let summary = "pwd echo next · exit 1 · 0.2s";
    let output = "line1\nline2\nline3\nline4";
    ui.feed.tool("pwd echo next", command);
    let closed = snapshot(&mut ui, 80, 25);
    assert_eq!(closed.matches("pwd").count(), 1);
    click(&mut ui, &closed, "▸ pwd");
    let running = snapshot(&mut ui, 80, 25);
    assert!(running.contains("running…"));
    click(&mut ui, &running, "Show all");
    ui.feed.tool_result(summary, output);
    let preview = snapshot(&mut ui, 80, 25);
    assert_eq!(preview.matches("pwd").count(), 1);
    assert!(preview.contains("echo   next") && preview.contains("exit 1 · 0.2s"));
    assert!(preview.contains("▸ Output (4 lines)") && !preview.contains("line4"));
    click(&mut ui, &preview, "▸ Output");
    let preview = snapshot(&mut ui, 80, 25);
    assert!(preview.contains("▾ Output (4 lines)") && preview.contains("line4"));
    click(&mut ui, &preview, "▾ pwd");
    let finished = snapshot(&mut ui, 80, 25);
    assert!(
        finished.contains("▸ pwd")
            && finished.contains("exit 1 · 0.2s")
            && !finished.contains("line1")
    );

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
    assert!(!screen.contains("pwd"));
    click(&mut resumed, &screen, "▸ Tasks (3)");
    let screen = snapshot(&mut resumed, 80, 32);
    assert!(screen.contains("▸ pwd") && !screen.contains("Output") && !screen.contains("line1"));
    click(&mut resumed, &screen, "▸ pwd");
    let screen = snapshot(&mut resumed, 80, 32);
    assert!(screen.contains("▸ Output (4 lines)") && !screen.contains("line1"));
    click(&mut resumed, &screen, "▸ Output");
    let screen = snapshot(&mut resumed, 80, 32);
    let mut lines = screen.lines().skip_while(|l| !l.contains("▾ pwd"));
    for expected in [
        "▾ pwd",
        "Show all",
        "exit 1 · 0.2s",
        "▾ Output (4 lines)",
        "line1",
        "line2",
        "line3",
        "line4",
        "▸ echo",
        "List files",
        "exit 0 · 0.1s",
        "▸ ls",
    ] {
        assert!(
            lines
                .next()
                .expect("replayed command row")
                .contains(expected),
            "{screen}"
        );
    }
    click(&mut resumed, &screen, "▾ pwd");
    assert!(snapshot(&mut resumed, 80, 25).contains("exit 1 · 0.2s"));
    Ok(())
}

#[test]
fn concurrent_calls_complete_in_their_original_rows() {
    let mut ui = Ui::default();
    let report = |usage| {
        let mut r = freehands::shell::ProcessReport::default();
        r.usage = usage;
        r
    };
    let (tx, first) = tokio::sync::watch::channel(report((None, None)));
    let (other, second) = tokio::sync::watch::channel(report((Some(25.0), Some(0.0))));
    for (id, resources) in [("first", first), ("second", second)] {
        ui.event(Update::Tool {
            resources,
            tool: "bash"
                .parse::<freehands::shell::ToolMode>()
                .expect("provider ID"),
            id: id.into(),
            title: id.into(),
            command: "pwd".into(),
        });
    }
    assert_eq!(ui.feed.phase, "Running 2 commands");
    let before = snapshot(&mut ui, 96, 20);
    let first = before.lines().find(|l| l.contains("first")).expect("first");
    assert!(!first.contains("CPU") && !first.contains("RAM") && !first.contains('—'));
    assert!(first.contains(['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏']));
    tx.send_replace(report((Some(4.2), None)));
    ui.event(Update::ToolResult {
        processes: Default::default(),
        output_file: None,
        id: "second".into(),
        summary: "second completed".into(),
        output: "b".into(),
    });
    assert_eq!(ui.feed.phase, "Running command");
    other.send_replace(report((Some(90.0), Some(90.0))));
    let mut t = Terminal::new(TestBackend::new(96, 20)).expect("terminal");
    t.draw(|f| ui.render(f, None)).expect("draw");
    let p = ui.theme.palette();
    for (title, expected, live) in [
        ("first", "━ 4.2%", true),
        ("second completed", "━ 25.0%", false),
    ] {
        let mut rows = t.backend().buffer().content.chunks(96);
        let row = rows
            .find(|row| {
                row.iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
                    .contains(title)
            })
            .expect("tool header");
        let text: String = row.iter().map(|c| c.symbol()).collect();
        assert!(
            text.split_whitespace().last() == expected.split_whitespace().last(),
            "{text}"
        );
        let next: String = rows
            .next()
            .expect("command")
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!text.contains("RAM"));
        assert_eq!(next.contains("RAM"), !live);
        let cpu = row.iter().position(|c| c.symbol() == "C").expect("CPU");
        if live {
            assert_eq!(row[cpu].fg, p.warn);
        } else {
            assert!(text.contains("│  second completed") && next.contains("0.0%"));
            assert_eq!(
                text.trim_end().chars().count(),
                next.trim_end().chars().count()
            );
            for cell in &row[cpu..] {
                if cell.symbol() != " " {
                    assert!(matches!(cell.fg, Color::Rgb(r, g, b) if r == g && g == b));
                }
            }
        }
    }
    ui.event(Update::ToolResult {
        processes: Default::default(),
        output_file: None,
        id: "first".into(),
        summary: "first completed".into(),
        output: "a".into(),
    });
    let done = snapshot(&mut ui, 80, 20);
    assert!(
        done.find("first completed").expect("first row")
            < done.find("second completed").expect("second row")
    );
}

#[test]
fn task_groups_are_per_turn_and_keep_results_after_reverse_completion() {
    let mut ui = Ui::default();
    ui.feed.user("first turn");
    for i in 0..12 {
        ui.feed.start_tool(
            i.to_string(),
            &format!("task {i}"),
            "pwd",
            "bash"
                .parse::<freehands::shell::ToolMode>()
                .expect("provider ID"),
            None,
        );
    }
    for i in (0..12).rev() {
        ui.feed.finish_tool(
            &i.to_string(),
            &format!("task {i} · exit 0 · 0.2s"),
            &format!("result {i}"),
        );
    }
    ui.feed.user("new turn");
    ui.feed.tool("latest", "ls");
    let screen = snapshot(&mut ui, 90, 60);
    assert!(
        screen.contains("▾ Tasks (1)") && screen.contains("latest") && !screen.contains("task 0")
    );
    click(&mut ui, &screen, "▸ Tasks (12)");
    let all = snapshot(&mut ui, 90, 60);
    assert_eq!(all.matches("▸ pwd").count(), 12);
    click(&mut ui, &all, "task 1 ");
    let opened = snapshot(&mut ui, 90, 60);
    click(&mut ui, &opened, "▸ Output (1 line)");
    let opened = snapshot(&mut ui, 90, 60);
    assert!(opened.contains("result 1") && !opened.contains("result 0"));
}

#[test]
fn replay_matches_reverse_completion_samples_to_repeated_commands() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("journal.jsonl"),
        r#"{"role":"tool","text":"First","command":"pwd"}
{"role":"tool","text":"Second","command":"pwd"}
{"role":"tool","text":"Third","command":"pwd"}
"#,
    )?;
    std::fs::write(
        dir.path().join("events.jsonl"),
        r#"{"kind":"resources","data":{"output_file":"b","cpu":13,"ram":29}}
{"kind":"resources","data":{"output_file":"a","cpu":42,"ram":17}}
{"kind":"tool_call","data":{"command":"pwd","output_file":"a"}}
{"kind":"tool_call","data":{"command":"pwd","output_file":"b"}}
{"kind":"tool_call","data":{"command":"pwd","output_file":"c"}}
"#,
    )?;
    let mut ui = Ui::default();
    crate::ui::chat::history::replay(&mut ui.feed, dir.path(), &Default::default())?;
    let screen = snapshot(&mut ui, 96, 24);
    click(&mut ui, &screen, "▸ Tasks (3)");
    let screen = snapshot(&mut ui, 96, 24);
    let mut rows = screen.lines().skip_while(|line| !line.contains("First"));
    for pct in ["42.0%", "17.0%", "▸ pwd", "13.0%", "29.0%"] {
        assert!(rows.next().expect("meter row").contains(pct));
    }
    assert_eq!(screen.matches("CPU").count(), 2);
    assert_eq!(screen.matches("RAM").count(), 2);
    Ok(())
}

#[test]
fn active_group_remembers_manual_collapse_and_closes_on_interruption() {
    let mut ui = Ui::default();
    ui.feed.user("running turn");
    ui.feed.tool("First task", "pwd");
    let screen = snapshot(&mut ui, 90, 30);
    click(&mut ui, &screen, "▾ Tasks (1)");
    ui.event(Update::Steered("adjust scope".into()));
    ui.feed.tool("Second task", "ls");
    let screen = snapshot(&mut ui, 90, 30);
    assert!(!screen.contains("Second task") && screen.contains("adjust scope"));
    click(&mut ui, &screen, "▸ Tasks (2)");
    let screen = snapshot(&mut ui, 90, 30);
    assert!(screen.contains("First task") && screen.contains("Second task"));
    ui.feed.end_tools();
    let screen = snapshot(&mut ui, 90, 30);
    assert!(screen.contains("▸ Tasks (2)") && !screen.contains("First task"));
}

#[test]
fn failed_command_stays_collapsed_until_clicked() {
    let mut ui = Ui::default();
    ui.feed.tool("Check status", "git status");
    ui.feed
        .tool_result("Check status · exit 1 · 0.1s", "failure details");
    let screen = snapshot(&mut ui, 80, 25);
    assert!(screen.contains("▾ Tasks (1)") && screen.contains("exit 1"));
    assert!(screen.contains("▸ git status") && !screen.contains("Output"));
    click(&mut ui, &screen, "▸ git status");
    let screen = snapshot(&mut ui, 80, 25);
    assert!(screen.contains("▸ Output") && !screen.contains("failure details"));
    ui.feed.finish_tasks();
    let screen = snapshot(&mut ui, 80, 25);
    assert!(screen.contains("▸ Tasks (1)") && !screen.contains("git status"));
}

#[test]
fn task_header_keeps_both_meters_above_the_command_when_expanded() {
    let mut ui = Ui::default();
    ui.feed.replay_tool(
        "Inspect repo · exit 1 · 0.4s",
        "git status --short",
        "bash"
            .parse::<freehands::shell::ToolMode>()
            .expect("provider ID"),
        "failed",
        {
            let mut sample = freehands::shell::ProcessReport::default();
            sample.usage = (Some(12.0), Some(8.0));
            sample
        },
    );
    for arrow in ["▸", "▾"] {
        let screen = snapshot(&mut ui, 80, 20);
        let mut rows = screen.lines().skip_while(|r| !r.contains("Inspect repo"));
        let title = rows.next().expect("title");
        let status = rows.next().expect("status");
        let command = rows.next().expect("command");
        assert!(title.contains("CPU") && title.contains("12.0%"));
        assert!(status.contains("exit 1 · 0.4s") && status.contains("8.0%"));
        assert_eq!(
            title.split_once("CPU").expect("CPU").0.chars().count(),
            status.split_once("RAM").expect("RAM").0.chars().count()
        );
        assert!(command.contains(&format!("{arrow} git status --short")));
        assert_eq!(screen.matches("exit 1").count(), 1);
        assert!(!screen.contains("failed"));
        assert_eq!(screen.contains("▸ Output"), arrow == "▾");
        click(&mut ui, &screen, "git status");
    }
}

#[test]
fn untitled_notebook_command_is_compact_until_expanded_or_sampled() {
    let mut ui = Ui::default();
    let report = |usage| {
        let mut r = freehands::shell::ProcessReport::default();
        r.usage = usage;
        r
    };
    let (tx, resources) = tokio::sync::watch::channel(report((None, None)));
    ui.event(Update::Tool {
        resources,
        tool: "ocaml"
            .parse::<freehands::shell::ToolMode>()
            .expect("provider ID"),
        id: "cell".into(),
        title: "let x = 1;;".into(),
        command: "let x = 1;;".into(),
    });
    let live = snapshot(&mut ui, 80, 24);
    assert!(live.contains("▸ let x") && !live.contains("running…"));
    tx.send_replace(report((Some(0.), Some(1.))));
    let metered = snapshot(&mut ui, 80, 24);
    assert!(metered.contains("OCaml") && metered.contains("CPU") && metered.contains("RAM"));
    tx.send_replace(report((None, None)));
    ui.event(Update::ToolResult {
        processes: Default::default(),
        output_file: None,
        id: "cell".into(),
        summary: "let x = 1;; · exit 0 · 0.0s".into(),
        output: "val x : int = 1".into(),
    });
    let closed = snapshot(&mut ui, 80, 24);
    assert!(!closed.contains("exit 0") && !closed.contains("│  Task") && !closed.contains("CPU"));
    click(&mut ui, &closed, "▸ let x");
    let open = snapshot(&mut ui, 80, 24);
    let mut rows = open.lines().skip_while(|line| !line.contains("▾ let x"));
    rows.next();
    assert!(rows.next().expect("status row").contains("exit 0 · 0.0s"));
    assert!(
        rows.next()
            .expect("output row")
            .contains("▸ Output (1 line)")
    );
    click(&mut ui, &open, "▸ Output");
    assert!(snapshot(&mut ui, 80, 24).contains("val x : int"));
}
