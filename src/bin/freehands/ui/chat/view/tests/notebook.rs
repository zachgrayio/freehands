use super::*;
use freehands::shell::ToolMode;

fn foreground(ui: &mut Ui, needle: &str) -> Color {
    let mut t = Terminal::new(TestBackend::new(96, 25)).expect("terminal");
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
        tool: ToolMode::Ocaml,
        id: "first".into(),
        title: "Check a path".into(),
        command: "let path =\n  \"foo.md\"\n\nin\n  read path;;\x1b]52;c;secret\x07".into(),
    });
    let closed = snapshot(&mut ui, 96, 25);
    assert!(closed.contains("▸ let path =…") && !closed.contains("foo.md"));
    assert_eq!(foreground(&mut ui, "let path"), ui.theme.palette().muted);
    click(&mut ui, &closed, "▸ let path");
    let open = snapshot(&mut ui, 96, 25);
    assert!(open.contains("▾ let path =") && open.contains("│        \"foo.md\""));
    assert!(open.contains("read path;;") && !open.contains("Show all") && !open.contains("secret"));
    assert_ne!(
        foreground(&mut ui, "let path"),
        foreground(&mut ui, "foo.md")
    );
    ui.event(Update::ToolResult {
        id: "first".into(),
        summary: "Check a path".into(),
        output: "text".into(),
    });
    let done = snapshot(&mut ui, 96, 25);
    assert!(done.contains("▾ let path") && done.contains("Output"));
    click(&mut ui, &done, "▾ let path");
    let finished = snapshot(&mut ui, 96, 25);
    assert!(finished.contains("│  Check a path"));
    assert_eq!(
        finished.lines().skip(1).collect::<Vec<_>>(),
        closed.lines().skip(1).collect::<Vec<_>>()
    );
}

#[test]
fn notebook_replay_shows_chevrons_and_formats_legacy_cells_only_when_expanded() -> anyhow::Result<()>
{
    let mut ui = Ui::default();
    let dir = tempfile::tempdir()?;
    let code = r#"Sys.readdir "." |> Array.to_list |> List.sort String.compare |> List.iter print_endline;;"#;
    let rows = [
        serde_json::json!({"role":"tool","text":"List files","command":code,"output":"[new notebook 0]"}),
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
    let closed = snapshot(&mut ui, 96, 25);
    assert!(closed.contains("Show 1 earlier task") && !closed.contains("Sys.readdir"));
    click(&mut ui, &closed, "Show 1 earlier task");
    let closed = snapshot(&mut ui, 96, 25);
    for label in ["▸ Sys.readdir", "▸ stack", "▸ pop", "▸ ls"] {
        assert!(closed.contains(label), "{label}");
    }
    click(&mut ui, &closed, "▸ Sys.readdir");
    let open = snapshot(&mut ui, 96, 25);
    assert!(open.contains("▾ Sys.readdir") && !open.contains("Show all"));
    assert_eq!(open.lines().filter(|line| line.contains("|>")).count(), 3);
    assert_ne!(foreground(&mut ui, "Sys.readdir"), ui.theme.palette().muted);
    Ok(())
}
