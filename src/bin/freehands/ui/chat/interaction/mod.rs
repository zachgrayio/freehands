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
    pub(super) selection: crate::ui::shared::selection::Selection,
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
    pub(super) fn copy(&mut self, text: &str) -> bool {
        match self.selection.write_clipboard(text) {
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
        let input = self.dispatch(event, idle);
        self.prompt.sync_photos();
        if !self.prompt.photos.is_empty()
            && let Input::Submit(text) | Input::Steer(text) = &input
        {
            let notice = if !idle {
                "Send images when the current turn finishes"
            } else if text.starts_with('/') {
                "Images belong in a chat message, not a command"
            } else if self
                .prompt
                .photos
                .iter()
                .any(|p| text.matches(&p.label).count() != 1)
            {
                "Use each attached image label exactly once"
            } else {
                return input;
            };
            self.interaction.notify(notice);
            return Input::None;
        }
        input
    }
    fn dispatch(&mut self, event: Event, idle: bool) -> Input {
        // An edit, a focus change, or opening a different UI while a check is
        // pending must not let a delayed result execute an abandoned cell.
        if matches!(&event,Event::Key(k) if k.kind!=KeyEventKind::Release)
            || matches!(
                &event,
                Event::FocusLost
                    | Event::Paste(_)
                    | Event::Mouse(crossterm::event::MouseEvent {
                        kind: MouseEventKind::Down(_),
                        ..
                    })
            )
        {
            self.notebook.composer.cancel_submit();
        }
        if self.preferences.active() {
            self.preferences.input(event);
            return Input::None;
        }
        if self.viewer.is_some() {
            return self.viewer_input(event);
        }
        if self.warnings.open {
            self.warnings.input(event, &mut self.interaction);
            if !self.warnings.open {
                self.interaction.toast = None;
            }
            return Input::None;
        }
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
        if self.feed.notebook()
            && let Some(input) = self.notebook.composer.pick(&event)
        {
            ui.selection.cancel();
            return input;
        }
        if self.feed.notebook() && self.notebook.input(&event, &mut self.feed) {
            ui.selection.cancel();
            return Input::None;
        }
        if self.feed.notebook()
            && self.feed.search.is_none()
            && self.feed.selected().is_none()
            && let Some(input) = self.notebook.composer.input(&event, idle)
        {
            ui.selection.cancel();
            return input;
        }
        match event {
            Event::Resize(..) => {
                self.composer.clear();
                ui.selection.cancel();
            }
            Event::Mouse(mouse) => {
                if self.drawer.mouse(mouse) {
                    ui.selection.cancel();
                    return Input::None;
                }
                let pos = Position::new(mouse.column, mouse.row);
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.composer.press(pos);
                        ui.selection.begin(pos);
                    }
                    MouseEventKind::Drag(MouseButton::Left) => ui.selection.extend(pos),
                    MouseEventKind::Up(MouseButton::Left) => {
                        if ui.selection.release_is_click(pos) {
                            if let Some(action) = self.composer.release(pos) {
                                ui.toast = None;
                                return self.composer_action(action, idle);
                            }
                            if self.context.area.contains(pos) || self.context.label.contains(pos) {
                                ui.toast = None;
                                self.context.open(self.api_context);
                            } else if ui.badge.contains(pos) {
                                ui.toast =
                                    Some((Notice::Stats, Instant::now() + Duration::from_secs(6)));
                            } else {
                                ui.toast = None;
                                if let Some(link) = self.feed.link_at(pos, self.theme.palette()) {
                                    self.open_link(link.to_owned());
                                } else if let Some((restore, inline)) = self.feed.click(pos) {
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
                ui.selection.cancel();
                if k.code == KeyCode::Esc && ui.toast.take().is_some() && self.feed.search.is_none()
                {
                    return Input::None;
                }
                if k.code == KeyCode::F(5)
                    && k.kind == KeyEventKind::Press
                    && self.warnings.available()
                {
                    ui.toast = None;
                    self.warnings.open = true;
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
                        KeyCode::Char('g' | 'G') if k.modifiers == KeyModifiers::CONTROL => {
                            return self.submit_prompt(!idle);
                        }
                        KeyCode::Enter => {
                            // A delivered modified key is stronger evidence than
                            // startup negotiation (e.g. a custom terminal mapping).
                            self.composer.show_ctrl_g = false;
                            return self.submit_prompt(!idle);
                        }
                        KeyCode::Char('v' | 'V') => {
                            if k.kind == KeyEventKind::Press
                                && let Err(e) = self.prompt.paste_image()
                            {
                                ui.notify(e.to_string());
                            }
                            return Input::None;
                        }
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
