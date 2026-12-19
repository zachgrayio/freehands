//! Shared mouse, message picker and clipboard handling, including during turns.
use super::{
    Input, Ui,
    feed::{Scroll, clean},
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::layout::{Position, Rect};
use std::time::Duration;
use tokio::time::Instant;

mod overlay;

#[derive(Default)]
pub(super) struct Interaction {
    // X11 clipboard ownership must outlive set_text.
    #[cfg(not(test))]
    pub(super) clipboard: Option<arboard::Clipboard>,
    #[cfg(test)]
    pub(super) clipboard: String,
    drag: Option<Drag>,
    toast: Option<(Notice, Instant)>,
    badge: Rect,
    undo: Option<(super::undo::Dialog, Box<freehands::session::undo::Restore>)>,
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
    pub(super) fn copy_notice(&mut self, text: &str) -> String {
        match self.write_clipboard(text) {
            Ok(()) => "Copied to clipboard".into(),
            Err(e) => format!("Clipboard unavailable: {}", clean(&e.to_string())),
        }
    }
    pub(super) fn pane_drag(&mut self, event: &Event, areas: &[Rect], area: &mut Rect) {
        if let Event::Mouse(m) = event {
            let pos = Position::new(m.column, m.row);
            match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    self.drag = areas.iter().find(|a| a.contains(pos)).map(|a| {
                        *area = *a;
                        Drag {
                            start: pos,
                            end: pos,
                            released: false,
                        }
                    });
                }
                MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                    if let Some(drag) = &mut self.drag {
                        drag.end = pos;
                        drag.released = matches!(m.kind, MouseEventKind::Up(_));
                        if drag.released && drag.start == pos {
                            self.drag = None;
                        }
                    }
                }
                MouseEventKind::Moved => (),
                _ => self.drag = None,
            }
        } else {
            self.drag = None;
        }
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
        if let Some(dialog) = &mut self.context.dialog {
            let input = dialog.input(event, idle);
            if matches!(input, Input::CloseContext) {
                self.context.dialog = None;
                return Input::None;
            }
            return input;
        }
        if let Some((dialog, _)) = &mut ui.undo {
            return match dialog.input(event) {
                Some(yes) => {
                    if let Some((_, restore)) = ui.undo.take()
                        && yes
                        && idle
                    {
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
                if self.drawer.mouse(mouse) {
                    ui.drag = None;
                    return Input::None;
                }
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
                            } else if self.context.area.contains(pos)
                                || self.context.label.contains(pos)
                            {
                                ui.toast = None;
                                self.context.open(self.api_context);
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
                if k.code == KeyCode::F(6) && k.kind == KeyEventKind::Press {
                    ui.toast = None;
                    self.context.open(self.api_context);
                    return Input::None;
                }
                if let KeyCode::F(n @ 1..=3) = k.code {
                    if k.kind == KeyEventKind::Press {
                        self.drawer.key(n);
                    }
                    return Input::None;
                }
                if k.code == KeyCode::F(4) {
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
                // Only leave the editor on its first visual row: a soft-wrapped
                // draft can have several screen rows on logical line zero.
                if k.code == KeyCode::Up
                    && k.modifiers.is_empty()
                    && self.prompt.menu.is_empty()
                    && !self.prompt.help
                    && !self.prompt.area.is_selecting()
                    && self.prompt.area.screen_cursor().row == 0
                {
                    ui.toast = None;
                    self.feed.select(0);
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
}
