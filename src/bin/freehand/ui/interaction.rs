//! Shared mouse, message picker and clipboard handling, including during turns.
use super::{
    Input, Ui,
    feed::{Scroll, clean},
    theme::Palette,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{Block, Clear, Paragraph},
};
use std::time::Duration;
use tokio::time::Instant;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Interaction {
    // X11 clipboard ownership must outlive set_text.
    #[cfg(not(test))]
    clipboard: Option<arboard::Clipboard>,
    #[cfg(test)]
    pub(super) clipboard: String,
    drag: Option<Drag>,
    toast: Option<(Notice, Instant)>,
    badge: Rect,
}

#[derive(Default)]
pub(super) struct Connection {
    pub first: Option<Duration>,
    pub elapsed: Option<Duration>,
    pub ttft: Option<f32>,
    pub bytes: usize,
}

enum Notice {
    Stats,
    Message(String),
}

struct Drag {
    start: Position,
    end: Position,
    released: bool,
}

impl Drag {
    fn selection(&self, buf: &mut Buffer, p: Palette) -> String {
        let point = |pos: Position| {
            (
                pos.y.min(buf.area.bottom() - 1),
                pos.x.min(buf.area.right() - 1),
            )
        };
        let (a, b) = (point(self.start), point(self.end));
        let ((top, left), (bottom, right)) = (a.min(b), a.max(b));
        let mut text = String::new();
        for y in top..=bottom {
            let start = if y == top { left } else { buf.area.x };
            let end = if y == bottom {
                right + 1
            } else {
                buf.area.right()
            };
            if self.released {
                if y > top {
                    text.push('\n')
                }
                // Skip continuation cells of wide terminal glyphs.
                let mut x = buf.area.x;
                while x < end {
                    let symbol = buf[(x, y)].symbol();
                    x = x.saturating_add(symbol.width().max(1) as u16);
                    if x > start {
                        text.push_str(symbol)
                    }
                }
                text.truncate(text.trim_end_matches(' ').len());
            } else {
                buf.set_style(
                    Rect::new(start, y, end - start, 1),
                    Style::new().bg(p.accent).fg(p.base),
                );
            }
        }
        text
    }
}

impl Interaction {
    fn notify(&mut self, text: impl Into<String>) {
        self.toast = Some((
            Notice::Message(text.into()),
            Instant::now() + Duration::from_secs(3),
        ));
    }
    pub async fn expire(&mut self) {
        if let Some((_, deadline)) = self.toast {
            tokio::time::sleep_until(deadline).await;
            self.toast = None;
        } else {
            std::future::pending().await
        }
    }
    #[cfg(not(test))]
    fn write_clipboard(&mut self, text: &str) -> Result<(), arboard::Error> {
        let clipboard = match &mut self.clipboard {
            Some(clipboard) => clipboard,
            None => self.clipboard.insert(arboard::Clipboard::new()?),
        };
        clipboard.set_text(text)
    }
    #[cfg(test)]
    fn write_clipboard(&mut self, text: &str) -> Result<(), arboard::Error> {
        self.clipboard = text.to_owned();
        Ok(())
    }
    fn copy(&mut self, text: &str) {
        match self.write_clipboard(text) {
            Ok(()) => self.notify("Copied to clipboard"),
            Err(e) => self.notify(format!("Clipboard unavailable: {}", clean(&e.to_string()))),
        }
    }
}

impl Ui {
    pub(super) fn start_copy(&mut self) {
        self.interaction.toast = None;
        self.feed.select(0);
        if self.feed.selected().is_none() {
            self.interaction.notify("No messages to copy")
        }
    }
    pub(super) fn input(&mut self, event: Event) -> Input {
        let ui = &mut self.interaction;
        match event {
            Event::Resize(..) => ui.drag = None,
            Event::Mouse(mouse) => {
                let pos = Position::new(mouse.column, mouse.row);
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        ui.drag = Some(Drag {
                            start: pos,
                            end: pos,
                            released: false,
                        });
                    }
                    MouseEventKind::Drag(MouseButton::Left) => {
                        if let Some(drag) = &mut ui.drag {
                            drag.end = pos
                        }
                    }
                    MouseEventKind::Up(MouseButton::Left) => {
                        if let Some(mut drag) = ui.drag.take() {
                            if drag.start != pos {
                                drag.end = pos;
                                drag.released = true;
                                ui.drag = Some(drag);
                            } else if ui.badge.contains(pos) {
                                ui.toast =
                                    Some((Notice::Stats, Instant::now() + Duration::from_secs(6)));
                            } else {
                                ui.toast = None;
                                self.feed.click(pos);
                            }
                        }
                    }
                    _ => return self.prompt.input(event),
                }
                return Input::None;
            }
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                ui.drag = None;
                if k.code == KeyCode::Esc && ui.toast.take().is_some() && self.feed.search.is_none()
                {
                    return Input::None;
                }
                if k.code == KeyCode::F(3) {
                    if k.kind == KeyEventKind::Press {
                        ui.toast = None;
                        if self.feed.selected().is_some() {
                            self.feed.deselect();
                        }
                        self.feed.toggle_search();
                    }
                    return Input::None;
                }
                if let Some(search) = &mut self.feed.search {
                    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                    match k.code {
                        KeyCode::Esc => self.feed.toggle_search(),
                        KeyCode::Char('q' | 'c' | 'C') if ctrl => {
                            self.feed.toggle_search();
                            return self.prompt.input(event);
                        }
                        KeyCode::Up => return Input::Scroll(Scroll::Lines(-1)),
                        KeyCode::Down => return Input::Scroll(Scroll::Lines(1)),
                        KeyCode::PageUp | KeyCode::PageDown => return self.prompt.input(event),
                        KeyCode::Home | KeyCode::End if ctrl => return self.prompt.input(event),
                        KeyCode::Char(c) if c.is_control() => (),
                        KeyCode::Char('m') if ctrl => (),
                        KeyCode::Char(_)
                        | KeyCode::Backspace
                        | KeyCode::Delete
                        | KeyCode::Home
                        | KeyCode::End
                        | KeyCode::Left
                        | KeyCode::Right => {
                            search.editor.input(k);
                        }
                        _ => (),
                    }
                    return Input::None;
                }
                if let Some(source) = self.feed.selected() {
                    match k.code {
                        KeyCode::Up => self.feed.select(-1),
                        KeyCode::Down => self.feed.select(1),
                        KeyCode::Enter => {
                            ui.copy(source);
                            self.feed.deselect();
                        }
                        KeyCode::Esc => self.feed.deselect(),
                        KeyCode::Char('q' | 'c' | 'C')
                            if k.modifiers.contains(KeyModifiers::CONTROL) =>
                        {
                            self.feed.deselect();
                            return self.prompt.input(event);
                        }
                        KeyCode::PageUp | KeyCode::PageDown => return self.prompt.input(event),
                        _ => (),
                    }
                    return Input::None;
                }
            }
            Event::Paste(_) if self.feed.selected().is_some() => return Input::None,
            Event::Paste(ref text) if let Some(search) = &mut self.feed.search => {
                search
                    .editor
                    .insert_str(clean(text).replace(['\n', '\t'], " "));
                return Input::None;
            }
            _ => (),
        }
        self.prompt.input(event)
    }

    pub(super) fn project_row(&mut self, f: &mut Frame, area: Rect, p: Palette) {
        let protocol = if self.plan { "http2" } else { "ws" };
        let mut badge = Line::from(vec![
            "● ".fg(if self.connection.first.is_some() {
                p.good
            } else {
                p.muted
            }),
            protocol.fg(p.muted),
        ]);
        if let Some(first) = self.connection.first {
            badge.push_span(format!(" {}ms", first.as_millis()).fg(p.muted));
        }
        let [path, right] =
            Layout::horizontal([Constraint::Min(0), Constraint::Length(badge.width() as u16)])
                .areas(area);
        self.interaction.badge = right;
        let width = path.width.saturating_sub(1);
        // Keep the project directory visible even on narrow terminals.
        let mut line = Line::from(self.project.as_str().fg(p.warn));
        if line.width() > width as usize {
            line = line.right_aligned();
        }
        f.render_widget(line, Rect { width, ..path });
        f.render_widget(badge, right);
    }

    pub(super) fn overlay(&mut self, f: &mut Frame, p: Palette) {
        let ui = &mut self.interaction;
        if let Some(drag) = &ui.drag
            && drag.start != drag.end
            && !f.area().is_empty()
        {
            let text = drag.selection(f.buffer_mut(), p);
            if drag.released {
                ui.drag = None;
                if !text.is_empty() {
                    ui.copy(&text)
                }
            }
        }
        let Some((notice, until)) = &ui.toast else {
            return;
        };
        if Instant::now() >= *until {
            ui.toast = None;
            return;
        }
        let lines = match notice {
            Notice::Message(text) => vec![Line::from(text.as_str())],
            Notice::Stats => {
                let stats = &self.connection;
                let mut lines = vec![Line::from(self.host.as_str().fg(p.accent).bold())];
                if let Some(first) = stats.first {
                    let label = if self.plan {
                        "HTTP headers"
                    } else {
                        "First WS event"
                    };
                    lines.push(format!("{label}  {}ms", first.as_millis()).into());
                    if let Some(elapsed) = stats.elapsed {
                        let ttft = stats
                            .ttft
                            .map_or_else(|| "—".into(), |s| format!("{:.0}ms", s * 1000.0));
                        lines.push(format!("TTFT  {ttft}").into());
                        lines.push(format!("Response  {}ms", elapsed.as_millis()).into());
                        lines.push(format!("Request  {} bytes", stats.bytes).into());
                    } else {
                        lines.push("Receiving response…".into())
                    }
                } else {
                    lines.push("No response yet".into())
                }
                lines
            }
        };
        let screen = f.area();
        let width = lines
            .iter()
            .map(Line::width)
            .max()
            .unwrap_or_default()
            .saturating_add(4)
            .min(screen.width as usize) as u16;
        let height = (lines.len() as u16 + 2).min(screen.height.saturating_sub(2));
        let rect = Rect::new(
            screen.right() - width,
            screen.bottom().saturating_sub(height + 2),
            width,
            height,
        );
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines)
                .fg(p.text)
                .bg(p.panel)
                .block(Block::bordered().border_style(p.edge)),
            rect,
        );
    }
}
