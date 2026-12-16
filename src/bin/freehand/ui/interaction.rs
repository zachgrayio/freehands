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
    undo: Option<(super::undo::Dialog, Box<freehand::session::undo::Restore>)>,
}

#[derive(Default)]
pub(super) struct Connection {
    pub interrupted: bool,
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
    pub(super) fn notify(&mut self, text: impl Into<String>) {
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
    fn copy(&mut self, text: &str) -> bool {
        match self.write_clipboard(text) {
            Ok(()) => {
                self.notify("Copied to clipboard");
                true
            }
            Err(e) => {
                self.notify(format!("Clipboard unavailable: {}", clean(&e.to_string())));
                false
            }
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
        self.handle(event, true)
    }
    pub(super) fn handle(&mut self, event: Event, idle: bool) -> Input {
        let ui = &mut self.interaction;
        if let Some((dialog, _)) = &mut ui.undo {
            return match dialog.input(event) {
                Some(yes) => {
                    let (_, restore) = ui.undo.take().unwrap();
                    if yes && idle {
                        Input::Undo(restore)
                    } else {
                        Input::None
                    }
                }
                None => Input::None,
            };
        }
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
                                if let Some((restore, inline)) = self.feed.click(pos) {
                                    if idle {
                                        ui.undo = Some((
                                            super::undo::Dialog::new(restore, inline),
                                            Box::new(restore.clone()),
                                        ));
                                    } else {
                                        ui.notify("Wait for the turn to finish before undoing");
                                    }
                                }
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
                if k.modifiers == KeyModifiers::CONTROL
                    || (cfg!(target_os = "macos") && k.modifiers == KeyModifiers::SUPER)
                {
                    match k.code {
                        KeyCode::Char('a' | 'A') => {
                            ui.toast = None;
                            self.prompt.close();
                            self.prompt.area.select_all();
                            return Input::None;
                        }
                        KeyCode::Char('x' | 'X') => {
                            if self.prompt.area.cut() {
                                if !ui.copy(&self.prompt.area.yank_text()) {
                                    self.prompt.area.undo();
                                }
                                self.prompt.layout = None;
                                self.prompt.suggest();
                            }
                            return Input::None;
                        }
                        _ => (),
                    }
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

    // Return the free part of the border, leaving a rule between the badges.
    pub(super) fn connection_badge(&mut self, f: &mut Frame, input: Rect, p: Palette) -> Rect {
        let protocol = if self.plan { "http2" } else { "ws" };
        let stats = &self.connection;
        let dot = if stats.first.is_some() && !stats.interrupted {
            p.good
        } else {
            p.muted
        };
        let latency = match stats.first {
            Some(first) => format!(" {}ms ", first.as_millis()).fg(p.muted),
            None => " —ms ".fg(p.muted),
        };
        let mut badge = Line::from(vec![" ● ".fg(dot), protocol.fg(p.muted), latency]);
        if let Some(fps) = self.draw_rate.fps(std::time::Instant::now()) {
            let rate = format!("· {fps} fps ").fg(p.muted);
            if badge.width() + rate.width() + 20 <= usize::from(input.width) {
                badge.push_span(rate);
            }
        }
        // Use the input's top border, not an extra row of scrollback.
        let width = (badge.width() as u16).min(input.width.saturating_sub(4));
        let x = input.right().saturating_sub(width + 2);
        let rect = Rect::new(x, input.y, width, input.height.min(1));
        self.interaction.badge = rect;
        f.render_widget(badge, rect);
        let left = input.x.saturating_add(2);
        Rect::new(left, input.y, x.saturating_sub(left + 1), rect.height)
    }

    pub(super) fn project_row(&self, f: &mut Frame, area: Rect, meter_x: Option<u16>, p: Palette) {
        let mut path = area;
        if let Some(x) = meter_x {
            let room = area.right().saturating_sub(x);
            let labels = if self.api_context {
                ["🧠 API-managed context", "🧠 API"]
            } else {
                ["🧠 self-managed context", "🧠 self"]
            };
            if let Some(label) = labels.into_iter().find(|s| s.width() <= usize::from(room)) {
                path.width = x.saturating_sub(path.x);
                f.render_widget(label.fg(p.muted), Rect::new(x, area.y, room, area.height));
            }
        }
        let width = path.width.saturating_sub(1);
        // Keep the project directory visible even on narrow terminals.
        let mut line = Line::from(self.project.as_str().fg(p.warn));
        if line.width() > width as usize {
            line = line.right_aligned();
        }
        f.render_widget(line, Rect { width, ..path });
    }

    pub(super) fn overlay(&mut self, f: &mut Frame, p: Palette) {
        let ui = &mut self.interaction;
        if let Some((dialog, _)) = &mut ui.undo {
            dialog.draw(f, p);
            return;
        }
        if let Some(drag) = &ui.drag
            && drag.start != drag.end
            && !f.area().is_empty()
        {
            let text = drag.selection(f.buffer_mut(), p);
            if drag.released {
                ui.drag = None;
                if !text.is_empty() {
                    ui.copy(&text);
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
                    } else if stats.interrupted {
                        lines.push("Response interrupted".into())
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
        let bottom = match notice {
            Notice::Stats if ui.badge.y >= height => ui.badge.y,
            _ => screen.bottom().saturating_sub(2),
        };
        let rect = Rect::new(
            screen.right() - width,
            bottom.saturating_sub(height),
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
