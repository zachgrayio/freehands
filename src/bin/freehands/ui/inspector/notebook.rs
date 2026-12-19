//! The live worksheet is a read-only projection of the interpreter plus a
//! separate composer. Saved journal rows are only used by History.
use super::{
    Arc, Block, Buffer, Command, Constraint, Event, Inspector, Intent, Key, KeyModifiers, Layout,
    Line, Margin, Mouse, MouseButton, Palette, Paragraph, Position, Rect, Stylize, Syntax, Widget,
    Wrap, clean, editor,
};
use crate::ui::view::{composer_border, style_composer};
use freehands::shell::{NotebookState, NotebookView};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Book {
    pub(super) history: bool,
    pub(super) history_button: Rect,
    runtime: NotebookView,
    pub(super) draft: editor::Draft,
    hide_env: bool,
    filter: String,
    filtering: bool,
    filter_box: Rect,
    env_button: Rect,
    pub(super) env: Rect,
    pub(super) editor: Rect,
    env_scroll: u16,
    pop: Rect,
    confirm_pop: bool,
    headers: Vec<(u16, usize)>,
    visible_code: std::collections::HashMap<usize, (Arc<freehands::shell::NotebookCell>, Syntax)>,
    folded: HashSet<usize>,
    last: usize,
    pub(super) offset: usize,
    limit: usize,
}

impl Inspector {
    pub fn attach(&mut self, runtime: NotebookView) {
        self.book.runtime = runtime;
    }

    pub(super) fn repl_input(&mut self, event: Event) -> Option<Intent> {
        let b = &mut self.book;
        if b.confirm_pop {
            b.confirm_pop = false;
            match event {
                Event::Key(k) if k.code == Key::Char('y') => {
                    return Some(Intent::Send(Command::Pop));
                }
                Event::Mouse(m)
                    if m.kind == Mouse::Down(MouseButton::Left)
                        && b.pop.contains(Position::new(m.column, m.row)) =>
                {
                    return Some(Intent::Send(Command::Pop));
                }
                Event::Mouse(m) if m.kind != Mouse::Down(MouseButton::Left) => b.confirm_pop = true,
                Event::Resize(..) => b.confirm_pop = true,
                _ => (),
            }
            return None;
        }
        match event {
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    Mouse::ScrollDown | Mouse::ScrollUp => {
                        let step = if m.kind == Mouse::ScrollUp { -3 } else { 3 };
                        if b.env.contains(pos) {
                            b.env_scroll = b.env_scroll.saturating_add_signed(step);
                        } else {
                            b.offset = b
                                .offset
                                .saturating_add_signed(-isize::from(step))
                                .min(b.limit);
                        }
                    }
                    Mouse::Down(MouseButton::Left) => {
                        b.filtering = b.filter_box.contains(pos);
                        if b.editor.contains(pos) && !self.pending {
                            let (y, x) = self.field.scroll_offset();
                            let at = self.field.screen_to_data(
                                usize::from(y) + usize::from(pos.y - b.editor.y),
                                usize::from(x) + usize::from(pos.x - b.editor.x),
                            );
                            self.field.cancel_selection();
                            self.field.move_cursor(ratatui_textarea::CursorMove::Jump(
                                at.0 as u16,
                                at.1 as u16,
                            ));
                        }
                        if b.history_button.contains(pos) {
                            return self.history();
                        }
                        if b.env_button.contains(pos) {
                            b.hide_env = !b.hide_env;
                        }
                        if b.pop.contains(pos) && !self.pending {
                            b.confirm_pop = true;
                        }
                        if self.action.contains(pos) {
                            return self.activate();
                        }
                        if self.body.contains(pos)
                            && let Some(&(_, i)) = b.headers.iter().find(|(y, _)| *y == pos.y)
                            && !b.folded.remove(&i)
                        {
                            b.folded.insert(i);
                        }
                    }
                    _ => (),
                }
            }
            Event::Key(k) if b.filtering => {
                match k.code {
                    Key::Esc => {
                        b.filter.clear();
                        b.filtering = false;
                    }
                    Key::Enter => b.filtering = false,
                    Key::Backspace => {
                        b.filter.pop();
                    }
                    Key::Char(c) => b.filter.push(c),
                    _ => (),
                }
                b.env_scroll = 0;
            }
            Event::Key(k) => match k.code {
                Key::Esc => return Some(Intent::Chat),
                Key::F(6) => return self.history(),
                Key::F(7) => b.hide_env = !b.hide_env,
                Key::PageUp => {
                    b.offset = b
                        .offset
                        .saturating_add(usize::from(self.body.height.max(1)))
                        .min(b.limit)
                }
                Key::PageDown => {
                    b.offset = b
                        .offset
                        .saturating_sub(usize::from(self.body.height.max(1)))
                }
                Key::Enter if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    return self.activate();
                }
                Key::Tab
                    if !self.pending && editor::accept(&mut self.field, &b.runtime.snapshot()) =>
                {
                    self.notice.clear();
                }
                _ if !self.pending => {
                    self.notice.clear();
                    self.field.input(k);
                }
                _ => (),
            },
            Event::Paste(s) if b.filtering => {
                b.filter.push_str(&clean(&s).replace('\n', " "));
                b.env_scroll = 0;
            }
            Event::Paste(s) if !self.pending => {
                self.notice.clear();
                self.field.insert_str(s);
            }
            _ => (),
        }
        None
    }
    fn history(&mut self) -> Option<Intent> {
        self.book.history = true;
        self.tail = true;
        Some(Intent::Refresh)
    }

    pub(super) fn draw_repl(&mut self, mut buf: Buffer, p: Palette) -> Buffer {
        let area = buf
            .area
            .inner(Margin::new(if buf.area.width >= 60 { 2 } else { 0 }, 0));
        let b = &mut self.book;
        let state = b.runtime.snapshot();
        if state.running.is_some()
            || state.depth == 0
            || self.pending
            || b.last != state.cells.len()
        {
            b.confirm_pop = false;
        }
        let padding = if area.width >= 32 { 3 } else { 1 };
        let width = area.width.saturating_sub(4 + padding * 2).max(1);
        let mut source = self.field.lines().join("\n");
        b.draft.update(&source);
        source.push(' ');
        let rows = Paragraph::new(source)
            .wrap(Wrap { trim: false })
            .line_count(width)
            .clamp(1, 8.min(usize::from(area.height / 3).max(1))) as u16;
        let inset = u16::from(area.height >= 14);
        let [head, _, main, note, input, foot, _] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(rows + 2 + 2 * inset),
            Constraint::Length(1),
            Constraint::Length(inset),
        ])
        .areas(area);
        let [title, env, history, pop] = Layout::horizontal([
            Constraint::Min(0),
            Constraint::Length(14),
            Constraint::Length(10),
            Constraint::Length(if b.confirm_pop { 12 } else { 5 }),
        ])
        .areas(head);
        b.history_button = history;
        b.env_button = env;
        b.pop = if state.depth > 0 && state.running.is_none() && !self.pending {
            pop
        } else {
            Rect::default()
        };
        let status = if state.running.is_some() {
            "Running"
        } else if state.live {
            "Live"
        } else {
            "Ready"
        };
        Line::from(vec![
            "OCaml  ".bold(),
            status.fg(p.good),
            format!(
                "  ·  {} cell{}",
                state.depth,
                if state.depth == 1 { "" } else { "s" }
            )
            .fg(p.muted),
        ])
        .render(title, &mut buf);
        let visible = !b.hide_env && main.width >= 58;
        Line::from("Environment".underlined())
            .fg(if visible { p.accent } else { p.muted })
            .render(env, &mut buf);
        Line::from("History".underlined().fg(p.accent)).render(history, &mut buf);
        let button = if b.confirm_pop {
            "Confirm pop".fg(p.warn)
        } else if b.pop.is_empty() {
            "Pop".fg(p.muted)
        } else {
            "Pop".fg(p.accent)
        };
        Line::from(if b.pop.is_empty() {
            button
        } else {
            button.underlined()
        })
        .render(pop, &mut buf);
        let env_width = if visible {
            (main.width / 3).clamp(22, 42)
        } else {
            0
        };
        let [cells, env] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(env_width)]).areas(main);
        self.body = cells;
        b.env = env;
        b.filter_box = Rect::default();
        if visible {
            b.environment(&state, p, &mut buf);
        } else {
            b.filtering = false;
        }
        b.worksheet(&state, cells, p, &mut buf);
        self.notice_area = note;
        let warning = if b.confirm_pop {
            "Pop last cell? Y confirms · files and mutations stay changed"
        } else if self.pending {
            "Running…"
        } else {
            &self.notice
        };
        if !warning.is_empty() {
            Line::raw(warning).fg(p.warn).render(note, &mut buf);
        } else if !b.filtering {
            let choices = editor::suggestions(&self.field, &state);
            if !choices.is_empty() {
                Line::raw(format!(
                    "Tab  {}",
                    choices[..choices.len().min(5)].join("   ")
                ))
                .fg(p.accent)
                .render(note, &mut buf);
            } else if let Some(msg) = b.draft.message() {
                Line::raw(clean(msg)).fg(p.error).render(note, &mut buf);
            }
        }
        let border = composer_border(p);
        let inner = border.inner(input).inner(Margin::new(padding, inset));
        border.render(input, &mut buf);
        let [caret, editor] =
            Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(inner);
        "▸".fg(p.accent).bold().render(caret, &mut buf);
        style_composer(
            &mut self.field,
            p,
            b.filtering || self.pending || b.confirm_pop,
        );
        b.editor = editor;
        (&self.field).render(editor, &mut buf);
        b.draft.paint(&self.field, editor, &mut buf, p);
        let [run, help] =
            Layout::horizontal([Constraint::Length(10), Constraint::Min(0)]).areas(foot);
        self.action = run;
        Line::raw(" Run cell ")
            .fg(p.accent)
            .underlined()
            .render(run, &mut buf);
        Line::raw("  Tab complete · Ctrl+Enter run · F6 history · F7 environment · Esc chat")
            .fg(p.muted)
            .render(help, &mut buf);
        buf
    }
}

impl Book {
    fn environment(&mut self, state: &NotebookState, p: Palette, buf: &mut Buffer) {
        let border = Block::new()
            .borders(ratatui::widgets::Borders::LEFT)
            .border_style(p.edge);
        let inner = border.inner(self.env).inner(Margin::new(1, 0));
        border.render(self.env, buf);
        let [filter, _, list] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(inner);
        self.filter_box = filter;
        let query = self.filter.to_lowercase();
        let placeholder = if self.filtering {
            format!("{}█", self.filter)
        } else if query.is_empty() {
            "Filter bindings…".into()
        } else {
            self.filter.clone()
        };
        Line::raw(placeholder)
            .bg(p.panel)
            .fg(if self.filtering { p.text } else { p.muted })
            .render(filter, buf);
        let mut lines = Vec::new();
        for group in ["Values", "Functions", "Modules", "Types"] {
            let mut items: Vec<_> = state
                .bindings
                .iter()
                .filter(|(kind, name, _)| kind == group && name.to_lowercase().contains(&query))
                .collect();
            if items.is_empty() {
                continue;
            }
            items.sort_by_key(|(_, name, _)| name);
            lines.push(Line::from(vec![
                group.fg(p.accent).bold(),
                format!("  {}", items.len()).fg(p.muted),
            ]));
            for (_, name, detail) in items {
                lines.push(Line::raw(clean(name)).fg(p.text));
                if !detail.is_empty() {
                    lines.push(Line::raw(format!("  {}", clean(detail))).fg(p.muted));
                }
            }
            lines.push(Line::default());
        }
        if lines.is_empty() {
            lines.push(
                Line::raw(if query.is_empty() {
                    "No bindings yet"
                } else {
                    "No matches"
                })
                .fg(p.muted),
            );
        }
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
        self.env_scroll = self.env_scroll.min(
            text.line_count(list.width)
                .saturating_sub(list.height as usize)
                .min(65535) as u16,
        );
        text.scroll((self.env_scroll, 0)).render(list, buf);
    }

    fn worksheet(&mut self, state: &NotebookState, area: Rect, p: Palette, buf: &mut Buffer) {
        self.headers.clear();
        if area.is_empty() {
            return;
        }
        if self.last != state.cells.len() {
            self.folded.retain(|&i| i < state.depth);
            self.last = state.cells.len();
        }
        if state.cells.is_empty() && state.running.is_none() {
            self.visible_code.clear();
            self.limit = 0;
            self.offset = 0;
            Paragraph::new(vec![
                Line::raw("No live cells yet").bold(),
                Line::default(),
                Line::raw("Run a phrase below or let the agent start the notebook.").fg(p.muted),
                Line::raw("History is saved. Bindings only live in this runtime.").fg(p.muted),
                Line::default(),
                Line::raw("  let x = 21;;"),
                Line::raw("  x * 2;;"),
            ])
            .wrap(Wrap { trim: false })
            .render(area, buf);
            return;
        }
        // Each header occupies one row. Wrap code and results independently
        // so clicks stay aligned even when a cell wraps or is collapsed.
        let width = area.width.saturating_sub(4).max(1);
        let mut blocks = Vec::new();
        let mut cached = std::mem::take(&mut self.visible_code);
        // Work backwards from the tail. Do not rewrap the entire session on
        // every keystroke when the viewport contains only the last few cells.
        let mut height = 0usize;
        let visible_rows =
            usize::from(area.height).saturating_sub(usize::from(state.running.is_some()));
        for (i, cell) in state.cells.iter().enumerate().rev() {
            if height > self.offset + visible_rows + visible_rows.max(3) {
                break;
            }
            let closed = self.folded.contains(&i);
            let tag = if cell.failed {
                "Error".into()
            } else {
                format!("[{}]", i + 1)
            };
            let who = if cell.user {
                "You".into()
            } else {
                format!("Agent · {}", clean(&cell.title))
            };
            let header = Line::from(vec![
                if closed { "▸ " } else { "▾ " }.fg(p.muted),
                tag.fg(if cell.failed { p.error } else { p.accent }).bold(),
                format!("  {who}").fg(p.text),
                format!("  {} ms", cell.elapsed.as_millis()).fg(p.muted),
            ]);
            let mut lines = Vec::new();
            if !closed {
                // Reuse token boundaries across keystrokes. A pop can replace
                // the cell at the same index, so compare identity as well.
                let entry = cached
                    .remove(&i)
                    .filter(|(old, _)| Arc::ptr_eq(old, cell))
                    .unwrap_or_else(|| (cell.clone(), Syntax::new(&clean(&cell.code))));
                lines.extend(entry.1.lines(p));
                self.visible_code.insert(i, entry);
                if !cell.output.trim().is_empty() {
                    lines.push(Line::default());
                    lines.extend(clean(&cell.output).lines().map(|s| {
                        Line::raw(s.to_owned()).fg(if cell.failed { p.error } else { p.muted })
                    }));
                }
            }
            let text = Paragraph::new(lines).wrap(Wrap { trim: false });
            let count = if closed { 0 } else { text.line_count(width) };
            let block_height = 1 + count + usize::from(!closed);
            height += block_height;
            blocks.push((i, height, header, text, count));
        }
        self.limit = height.saturating_sub(visible_rows);
        self.offset = self.offset.min(self.limit);
        let start = self.limit - self.offset;
        let end = start + visible_rows;
        for (i, bottom, header, text, count) in blocks.into_iter().rev() {
            let top = height - bottom;
            if top >= end {
                break;
            }
            if top >= start {
                let y = area.y + (top - start) as u16;
                self.headers.push((y, i));
                header.render(Rect::new(area.x, y, area.width, 1), buf);
            }
            let first = (top + 1).max(start);
            let last = (top + 1 + count).min(end);
            if first < last && area.width > 4 {
                let rect = Rect::new(
                    area.x + 3,
                    area.y + (first - start) as u16,
                    width,
                    (last - first) as u16,
                );
                text.scroll(((first - top - 1) as u16, 0)).render(rect, buf);
            }
        }
        if let Some((title, since)) = &state.running {
            let spin = ["|", "/", "-", "\\"][(since.elapsed().as_millis() / 200 % 4) as usize];
            Line::raw(format!(
                "{spin} Running · {:.1}s  {}",
                since.elapsed().as_secs_f32(),
                clean(title)
            ))
            .fg(p.accent)
            .bg(p.base)
            .render(Rect::new(area.x, area.bottom() - 1, area.width, 1), buf);
        }
    }
}
