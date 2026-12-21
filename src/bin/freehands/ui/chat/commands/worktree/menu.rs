//! The picker only collects a request. No checkout or session changes until submit.
use super::{Action, EventStream, Policy, Result, Terminal, Ui, worktree::Layout};
use crate::{
    sessions::single,
    ui::{events::next_event, shared::theme::Palette},
};
use anyhow::Context;
use crossterm::event::{Event, KeyCode as Key, KeyEventKind, KeyModifiers as Mod};
use ratatui::{
    prelude::{Frame, Margin, Rect, Style, Stylize},
    widgets::{Block, BorderType, Clear, List, ListState},
};
use ratatui_textarea::TextArea;
use std::path::Path;

#[derive(Clone, Copy)]
enum Choice {
    Move,
    Fresh,
    Merge,
    Finish,
    Remove,
}

pub(super) async fn pick(
    ui: &mut Ui,
    cwd: &Path,
    keys: &mut EventStream,
    term: &mut Terminal,
) -> Result<Option<Action>> {
    let layout = Layout::discover(cwd)?;
    let branches = layout.branches()?;
    let linked = layout.current != layout.main;
    let at_root = layout.at_root(cwd)?;
    let others: Vec<_> = branches
        .iter()
        .filter(|(p, _)| **p != layout.main && **p != layout.current)
        .collect();
    let mut items = Vec::new();
    if at_root {
        items.push((Choice::Move, "Create and move this session"));
    }
    items.push((Choice::Fresh, "Start an isolated session"));
    if linked || !others.is_empty() {
        items.push((Choice::Merge, "Merge into main checkout"));
    }
    if linked && at_root {
        items.push((Choice::Finish, "Finish and return to main"));
    }
    if !others.is_empty() {
        items.push((Choice::Remove, "Remove a worktree"));
    }
    let labels = items.iter().map(|(_, s)| *s).collect::<Vec<_>>();
    let Some(i) = select(ui, keys, term, "Worktree", &labels).await? else {
        return Ok(None);
    };
    let choice = items[i].0;
    if matches!(choice, Choice::Move | Choice::Fresh) {
        return create(ui, keys, term, &layout, matches!(choice, Choice::Fresh)).await;
    }
    let remove = matches!(choice, Choice::Remove);
    let target = if remove || !linked {
        let names = others
            .iter()
            .map(|(path, b)| format!("{b} · {}", single(&path.display().to_string())))
            .collect::<Vec<_>>();
        let title = if remove {
            "Remove which worktree?"
        } else {
            "Merge which worktree?"
        };
        let Some(i) = select(ui, keys, term, title, &names).await? else {
            return Ok(None);
        };
        others[i].0
    } else {
        &layout.current
    };
    let source = branches
        .get(target)
        .context("Worktree is no longer registered")?;
    let dest = &branches[&layout.main];
    let (title, confirm, action) = match choice {
        Choice::Merge => (
            format!("Merge {source} into {dest}?"),
            "Merge and keep this worktree",
            Action::Merge(Some(target.display().to_string())),
        ),
        Choice::Finish => (
            format!("Merge {source} into {dest} and return?"),
            "Finish and remove checkout · keep branch",
            Action::Finish(false),
        ),
        Choice::Remove => (
            match Layout::discover(target)?.commits_outside_main() {
                Ok((n, base)) => format!("Remove {source}? · {n} commit(s) not in {base}"),
                Err(_) => format!("Remove {source}? · merge status unknown"),
            },
            "Remove checkout · keep branch",
            Action::Remove(Some(target.display().to_string()), false),
        ),
        _ => unreachable!(),
    };
    Ok((select(ui, keys, term, &title, &["Cancel", confirm]).await? == Some(1)).then_some(action))
}

// Anchor above the prompt, leaving the current conversation visible.
fn panel(f: &mut Frame, p: Palette, title: &str, rows: u16, hint: &str) -> Rect {
    let screen = f.area();
    let width = screen.width.min(68);
    let height = (rows + 3).min(screen.height);
    let gap = screen.height.saturating_sub(height).min(8);
    let area = Rect::new(
        (screen.width - width) / 2,
        screen.height - height - gap,
        width,
        height,
    );
    f.render_widget(Clear, area);
    f.render_widget(
        Block::bordered()
            .border_type(BorderType::Rounded)
            .title(format!(" {title} ").fg(p.accent).bold())
            .fg(p.edge)
            .bg(p.panel),
        area,
    );
    let mut body = area.inner(Margin::new(2, 1));
    body.height = body.height.saturating_sub(1);
    if body.height > 0 {
        f.render_widget(
            hint.fg(p.muted),
            Rect::new(body.x, body.bottom(), body.width, 1),
        );
    }
    body
}

fn cancel(k: crossterm::event::KeyEvent) -> bool {
    k.code == Key::Esc
        || (k.modifiers.contains(Mod::CONTROL) && matches!(k.code, Key::Char('c' | 'q')))
}

async fn select(
    ui: &mut Ui,
    keys: &mut EventStream,
    term: &mut Terminal,
    title: &str,
    labels: &[impl AsRef<str>],
) -> Result<Option<usize>> {
    let mut state = ListState::default();
    let mut i = 0;
    loop {
        let mut visible = false;
        term.draw(|f| {
            ui.render(f, None);
            let p = ui.theme.palette();
            let area = panel(
                f,
                p,
                title,
                labels.len().min(7) as u16,
                "↑↓ navigate · Enter select · Esc cancel",
            );
            visible = area.width >= 22 && area.height > 0;
            if !visible {
                f.render_widget("Resize · Esc cancel".fg(p.warn), area);
                return;
            }
            state.select(Some(i));
            f.render_stateful_widget(
                List::new(labels.iter().map(|s| s.as_ref()))
                    .fg(p.text)
                    .highlight_symbol("› ")
                    .highlight_style(Style::new().bg(p.accent).fg(p.base).bold()),
                area,
                &mut state,
            );
        })?;
        let Some(event) = next_event(keys).await else {
            return Ok(None);
        };
        if let Event::Key(k) = event? {
            if k.kind == KeyEventKind::Release {
                continue;
            }
            if cancel(k) {
                return Ok(None);
            }
            match k.code {
                Key::Enter if visible && k.kind == KeyEventKind::Press => return Ok(Some(i)),
                Key::Up | Key::BackTab => i = (i + labels.len() - 1) % labels.len(),
                Key::Down | Key::Tab => i = (i + 1) % labels.len(),
                _ => (),
            }
        }
    }
}

const POLICIES: [(Policy, &str); 4] = [
    (Policy::Auto, "Move my edits · ask about existing work"),
    (Policy::Keep, "Copy and keep originals"),
    (Policy::Clean, "Start clean · leave all edits here"),
    (
        Policy::MoveAll,
        "Move all eligible work, including existing edits",
    ),
];

async fn create(
    ui: &mut Ui,
    keys: &mut EventStream,
    term: &mut Terminal,
    layout: &Layout,
    fresh: bool,
) -> Result<Option<Action>> {
    let mut editors = [TextArea::default(), TextArea::default()];
    editors[0].set_placeholder_text("e.g. feat/parser");
    editors[1].set_placeholder_text("HEAD");
    let mut field = 0;
    let mut policy = 0;
    let mut error = String::new();
    let count = if fresh { 2 } else { 3 };
    let title = if fresh {
        "New isolated session"
    } else {
        "New worktree · move this session"
    };
    loop {
        let mut visible = false;
        term.draw(|f| {
            ui.render(f, None);
            let p = ui.theme.palette();
            let body = panel(
                f,
                p,
                title,
                4,
                if fresh {
                    "Tab fields · Enter create · Esc cancel"
                } else {
                    "Tab fields · ←→ changes · Enter create · Esc cancel"
                },
            );
            visible = body.height >= 4 && body.width >= 20;
            if !visible {
                f.render_widget("Resize to create".fg(p.warn), body);
                return;
            }
            let row = |y| Rect::new(body.x, body.y + y, body.width, 1);
            let value = |y| Rect::new(body.x + 10, body.y + y, body.width - 10, 1);
            let color = |i| if i == field { p.accent } else { p.text };
            for (i, editor) in editors.iter_mut().enumerate() {
                f.render_widget(["Branch", "Base"][i].fg(color(i)).bold(), row(i as u16));
                editor.set_cursor_line_style(Style::default());
                editor.set_placeholder_style(Style::new().fg(p.muted));
                editor.set_style(Style::new().fg(p.text));
                editor.set_cursor_style(if i == field {
                    Style::new().bg(p.accent).fg(p.base)
                } else {
                    Style::default()
                });
                f.render_widget(&*editor, value(i as u16));
            }
            f.render_widget("Changes".fg(color(2)).bold(), row(2));
            let label = if fresh {
                "New chat · leave edits here"
            } else {
                POLICIES[policy].1
            };
            f.render_widget(label.fg(color(2)), value(2));
            f.render_widget(error.as_str().fg(p.error), row(3));
        })?;
        let Some(event) = next_event(keys).await else {
            return Ok(None);
        };
        let k = match event? {
            Event::Key(k) if k.kind != KeyEventKind::Release => k,
            Event::Paste(t) if field < 2 => {
                editors[field].insert_str(single(&t));
                error.clear();
                continue;
            }
            _ => continue,
        };
        if cancel(k) {
            return Ok(None);
        }
        error.clear();
        match k.code {
            Key::Enter if visible && k.kind == KeyEventKind::Press => {
                let name = editors[0].lines()[0].trim().to_string();
                let base = editors[1].lines()[0].trim();
                let base = (!base.is_empty()).then(|| base.to_owned());
                if let Err(e) = layout.validate_start(&name, base.as_deref()) {
                    error = single(&e.to_string());
                    continue;
                }
                return Ok(Some(if fresh {
                    Action::Fresh(name, base)
                } else {
                    Action::Move(Some(name), base, POLICIES[policy].0)
                }));
            }
            Key::Enter => (),
            Key::Tab | Key::Down => field = (field + 1) % count,
            Key::BackTab | Key::Up => field = (field + count - 1) % count,
            Key::Left if field == 2 => policy = (policy + POLICIES.len() - 1) % POLICIES.len(),
            Key::Right | Key::Char(' ') if field == 2 => policy = (policy + 1) % POLICIES.len(),
            Key::Char('a') if field < 2 && k.modifiers.contains(Mod::CONTROL) => {
                editors[field].select_all()
            }
            Key::Char('j' | 'm') if k.modifiers.contains(Mod::CONTROL) => (),
            _ if field < 2 => {
                editors[field].input(k);
            }
            _ => (),
        }
    }
}
