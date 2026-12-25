//! Shared terminal fixtures and input helpers for rendering tests.
mod commands;
mod diffs;
mod drawer;
mod footer;
mod interaction;
mod layout;
mod notebook;
mod resume;
mod search;
mod undo;
mod viewer;

use super::*;
use crate::ui::chat::{ModelLabel, Theme};
use crossterm::event::{
    Event as InputEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton::Left, MouseEvent,
    MouseEventKind,
};
use freehands::agent::Event as Update;
use ratatui::backend::TestBackend;

fn snapshot(ui: &mut Ui, width: u16, height: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    t.draw(|f| ui.render(f, None)).expect("draw ui");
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
        show_cost: true,
        percent: 42,
        project: "~/projects/freehands".into(),
        model: ModelLabel::new("gpt-6.3-astra", "medium"),
        ..Ui::default()
    };
    ui.prompt.set("");
    ui.feed.banner(
        ModelLabel::new("gpt-6.3-astra", "medium"),
        "~/projects/freehands",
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
        .expect("clickable label row");
    let x = row
        .split_once(label)
        .expect("clickable label offset")
        .0
        .chars()
        .count() as u16;
    mouse(ui, MouseEventKind::Down(Left), x, y as u16);
    mouse(ui, MouseEventKind::Up(Left), x, y as u16);
}
fn key(ui: &mut Ui, code: KeyCode) {
    ui.input(InputEvent::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}
