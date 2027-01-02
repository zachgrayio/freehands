//! Translate page events into navigation or agent requests.
use super::{Command, Inspector, Intent, Link, Tab};
use crossterm::event::{Event, KeyCode as Key, KeyModifiers, MouseButton, MouseEventKind as Mouse};
use ratatui::layout::Position;

impl Inspector {
    pub(super) fn activate(&mut self) -> Option<Intent> {
        if self.pending || self.view_only {
            return None;
        }
        match self.link() {
            Link::Remove {
                index, revision, ..
            } if self.confirm => {
                self.confirm = false;
                Some(Intent::Send(Command::Delete(index, revision)))
            }
            Link::Remove { .. } => {
                self.confirm = true;
                None
            }
            Link::Turn(n) => Some(Intent::Send(Command::Jump(n))),
            _ if self.live_notebook => {
                let code = self.field.lines().join("\n");
                if code.trim().is_empty() {
                    return None;
                }
                Some(Intent::Send(Command::Eval(code)))
            }
            _ => None,
        }
    }
    fn select(&mut self, n: usize) {
        self.raw = false;
        self.selected = n.min(self.page.len().saturating_sub(1));
        self.scroll = 0;
        self.notice.clear();
    }
    pub fn input(&mut self, event: Event) -> Option<Intent> {
        if matches!(&event, Event::Key(k) if k.kind == crossterm::event::KeyEventKind::Release) {
            return None;
        }
        if self.tab == Tab::Audit && self.audit_input(&event) {
            return None;
        }
        let previous = self.book.runtime.mode();
        if self.language_input(&event) {
            return (self.book.history && previous != self.book.runtime.mode())
                .then_some(Intent::Refresh);
        }
        let live = self.live_notebook && !self.book.history;
        let panes = if live {
            [self.body, self.book.env, self.book.editor]
        } else {
            [self.list, self.info, self.body]
        };
        if let Some(pane) = self.interaction.pane_drag(&event, &panes) {
            self.selection = pane;
        }
        if self.tab == Tab::Processes {
            return self.process_input(event);
        }
        if !live
            && !self.confirm
            && let Event::Key(k) = &event
            && let Some(row) = self.page.row(self.selected)
        {
            if k.code == Key::F(2) && row.raw.is_some() {
                self.raw = !self.raw;
                self.scroll = 0;
                return None;
            }
            if matches!(k.code, Key::Char('c' | 'C'))
                && k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
            {
                let source = if self.tab == Tab::Outbox && !self.feeds.participants_focused() {
                    self.feeds.focused_text()?
                } else if self.raw {
                    row.raw.as_deref().unwrap_or(&row.body)
                } else if let Some((range, _)) = &row.code {
                    &row.body[range.clone()]
                } else {
                    &row.body
                };
                self.notice = self.interaction.copy_notice(source);
                return None;
            }
        }
        if self.tab == Tab::Outbox && self.feeds.input(&event, self.list.union(self.info)) {
            return None;
        }
        if self.tab == Tab::Notebook && self.live_notebook {
            if !self.book.history {
                return self.repl_input(event);
            }
            if matches!(&event, Event::Key(k) if matches!(k.code,Key::Esc|Key::F(6)))
                || matches!(&event,Event::Mouse(m) if m.kind==Mouse::Down(MouseButton::Left) && self.book.history_button.contains(Position::new(m.column,m.row)))
            {
                self.book.history = false;
                return None;
            }
        }
        if self.confirm {
            match event {
                Event::Key(k) if k.code == Key::Char('y') => return self.activate(),
                Event::Mouse(m) if m.kind == Mouse::Down(MouseButton::Left) => {
                    if self.action.contains(Position::new(m.column, m.row)) {
                        return self.activate();
                    }
                    self.confirm = false;
                }
                Event::Key(_) => self.confirm = false,
                _ => (),
            }
            return None;
        }
        match event {
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    Mouse::Down(MouseButton::Left) if self.divider.contains(pos) => {
                        self.dragging = true
                    }
                    Mouse::Drag(MouseButton::Left) if self.dragging => {
                        let width = self.list.width + self.body.width;
                        let min = 10.min(width / 4);
                        self.split = Some((m.column.clamp(min, width - min), width.max(1)));
                    }
                    Mouse::Up(MouseButton::Left) => self.dragging = false,
                    Mouse::Down(MouseButton::Left) if self.action.contains(pos) => {
                        return self.activate();
                    }
                    Mouse::Down(MouseButton::Left) if self.list.contains(pos) => {
                        let idx = self.top + usize::from(m.row - self.list.y);
                        if idx < self.page.len() {
                            self.select(idx);
                        }
                    }
                    Mouse::ScrollDown | Mouse::ScrollUp => {
                        let step = if m.kind == Mouse::ScrollUp { -1 } else { 1 };
                        if self.list.contains(pos) {
                            self.select(self.selected.saturating_add_signed(step));
                        } else {
                            self.scroll = self.scroll.saturating_add_signed(step as i16);
                        }
                    }
                    _ => (),
                }
            }
            Event::Key(k) => match k.code {
                Key::Esc => return Some(Intent::Chat),
                Key::F(5) => return Some(Intent::Refresh),
                Key::PageDown => {
                    self.scroll = self
                        .scroll
                        .saturating_add(self.body.height.saturating_sub(1))
                }
                Key::PageUp => {
                    self.scroll = self
                        .scroll
                        .saturating_sub(self.body.height.saturating_sub(1))
                }
                Key::Up => self.select(self.selected.saturating_sub(1)),
                Key::Down => self.select(self.selected + 1),
                Key::Home => self.select(0),
                Key::End => self.select(usize::MAX),
                Key::Enter if !self.live_notebook => {
                    return self.activate();
                }
                Key::Delete if matches!(self.link(), Link::Remove { .. }) => {
                    return self.activate();
                }
                _ => (),
            },
            _ => (),
        }
        None
    }
}
