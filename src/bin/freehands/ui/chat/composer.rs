//! Composer actions share the prompt's completion, trimming and command handling.
use super::{Control, Input, Ui, feed::clean, theme::Palette};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::prelude::*;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Mode,
    Send,
    Queue,
    Priority,
    Stop,
    Promote(usize),
    Remove(usize),
}

#[derive(Default)]
pub(super) struct Controls {
    pub(super) show_ctrl_g: bool,
    pub(super) mode: String,
    hits: Vec<(Rect, Action)>,
    pressed: Option<Action>,
}

impl Controls {
    pub(super) fn priority_key(&self) -> &'static str {
        if self.show_ctrl_g {
            "Ctrl+G"
        } else if cfg!(target_os = "macos") {
            "Cmd+Enter"
        } else {
            "Ctrl+Enter"
        }
    }

    #[cfg(feature = "gui")]
    pub(super) fn hints(&self) -> Vec<(Rect, &'static str)> {
        self.hits
            .iter()
            .map(|&(rect, action)| {
                (
                    rect,
                    match action {
                        Action::Mode => "Choose code mode · /code",
                        Action::Send => "Send message · Enter",
                        Action::Queue => "Send after this turn · Enter",
                        Action::Priority if cfg!(target_os = "macos") => {
                            "Send as soon as possible · Cmd+Enter"
                        }
                        Action::Priority => "Send as soon as possible · Ctrl+Enter",
                        Action::Stop => "Stop this turn · Esc",
                        Action::Promote(_) => "Send this follow-up as soon as possible",
                        Action::Remove(_) => "Remove from queue",
                    },
                )
            })
            .collect()
    }
    pub(super) fn begin_frame(&mut self) {
        self.hits.clear();
    }
    pub(super) fn clear(&mut self) {
        self.begin_frame();
        self.pressed = None;
    }
    pub(super) fn obscure(&mut self, area: Rect) {
        self.hits.retain(|(rect, _)| !rect.intersects(area));
    }
    fn at(&self, pos: Position) -> Option<Action> {
        self.hits
            .iter()
            .find(|(r, _)| r.contains(pos))
            .map(|(_, a)| *a)
    }
    pub(super) fn press(&mut self, pos: Position) {
        self.pressed = self.at(pos);
    }
    pub(super) fn release(&mut self, pos: Position) -> Option<Action> {
        self.pressed.take().filter(|a| Some(*a) == self.at(pos))
    }

    // Fill from the right edge. Record exactly the painted cells, never the gaps.
    fn button(&mut self, f: &mut Frame, row: &mut Rect, action: Action, text: &str, p: Palette) {
        let width = text.width() as u16;
        if row.is_empty() || row.width < width {
            return;
        }
        let rect = Rect::new(row.right() - width, row.y, width, 1);
        let label = match action {
            Action::Send | Action::Queue => text.fg(p.base).bg(p.accent).bold(),
            Action::Remove(_) | Action::Stop => text.fg(p.muted).bg(p.panel),
            _ => text.fg(p.accent).bg(p.panel).bold(),
        };
        f.render_widget(label, rect);
        self.hits.push((rect, action));
        row.width = row.width.saturating_sub(width + 1);
    }

    pub(super) fn buttons(
        &mut self,
        f: &mut Frame,
        area: Rect,
        busy: bool,
        live: bool,
        p: Palette,
    ) {
        if area.height < 3 || area.width < 16 {
            return;
        }
        // Reuse the bottom rule, leaving the entire editor width for the draft.
        let mut row = Rect::new(area.x + 3, area.bottom() - 1, area.width - 5, 1);
        if !busy {
            self.button(f, &mut row, Action::Send, " ↑ Send ", p);
            self.mode_label(f, row, false, p);
            return;
        }
        let compact = area.width < 32;
        self.button(f, &mut row, Action::Stop, " ■ ", p);
        let wide;
        let priority = match (area.width, live) {
            (..32, _) => " ↗ ",
            (52.., _) => {
                let action = if live { "Steer" } else { "Next step" };
                wide = format!(" ↗ {action:<9}  {} ", self.priority_key());
                &wide
            }
            (_, true) => "   ↗ Steer   ",
            (_, false) => " ↗ Next step ",
        };
        self.button(f, &mut row, Action::Priority, priority, p);
        self.button(
            f,
            &mut row,
            Action::Queue,
            if compact { " + " } else { " Queue " },
            p,
        );
        self.mode_label(f, row, true, p);
    }

    fn mode_label(&mut self, f: &mut Frame, mut row: Rect, busy: bool, p: Palette) {
        if self.mode.is_empty() {
            return;
        }
        let room = usize::from(row.width);
        let compact = self
            .mode
            .split_once(" · ")
            .map_or(self.mode.as_str(), |(mode, _)| mode);
        let text = if self.mode.width() <= room {
            &self.mode
        } else {
            compact
        };
        if text.width() > room {
            return;
        }
        row.width = text.width() as u16;
        if busy {
            f.render_widget(text.fg(p.muted), row);
        } else {
            f.render_widget(text.fg(p.accent).bold(), row);
            self.hits.push((row, Action::Mode));
        }
    }

    pub(super) fn queue(
        &mut self,
        f: &mut Frame,
        area: Rect,
        messages: Vec<(Option<usize>, String)>,
        live: bool,
        p: Palette,
    ) {
        for ((index, text), mut row) in messages.into_iter().rev().zip(area.rows().rev()) {
            if let Some(i) = index
                && row.width >= 24
            {
                self.button(f, &mut row, Action::Remove(i), " × ", p);
                self.button(f, &mut row, Action::Promote(i), " ↗ ", p);
            }
            let label = if index.is_some() {
                "queued"
            } else if live {
                "steer"
            } else {
                "next step"
            };
            let label = if row.width < 24 {
                String::new()
            } else if row.width >= 48 && row.bottom() == area.bottom() {
                format!("{label} · Alt+↑ recall")
            } else {
                label.into()
            };
            let width = row.width.min(label.width() as u16);
            f.render_widget(
                label.fg(p.muted),
                Rect::new(row.right() - width, row.y, width, 1),
            );
            row.width = row.width.saturating_sub(width + 1);
            f.render_widget(
                Line::from(vec!["   ↳ ".fg(p.accent), clean(&text).fg(p.text)]),
                row,
            );
        }
    }
}

impl Ui {
    pub(super) fn queued(&self, control: Option<&Control>) -> Vec<(Option<usize>, String)> {
        let Some(c) = control else { return vec![] };
        if self.feed.search.is_some() || self.feed.selected().is_some() {
            return vec![];
        }
        let steering = c.previews();
        self.followups
            .iter()
            .enumerate()
            .skip(self.followups.len().saturating_sub(3 - steering.len()))
            .map(|(i, s)| {
                (
                    Some(i),
                    s.chars().take(160).take_while(|c| *c != '\n').collect(),
                )
            })
            .chain(steering.into_iter().map(|s| (None, s)))
            .collect()
    }

    pub(super) fn submit_prompt(&mut self, priority: bool) -> Input {
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match self.prompt.input(enter) {
            Input::Submit(s) if priority => Input::Steer(s),
            other => other,
        }
    }

    pub(super) fn composer_action(&mut self, action: Action, idle: bool) -> Input {
        match action {
            Action::Mode if idle => {
                if self.prompt.area.lines() == [""] {
                    self.prompt.set("/code ");
                    self.prompt.suggest();
                } else {
                    self.interaction
                        .notify("Use /code NAME in an empty prompt to switch modes");
                }
                Input::None
            }
            Action::Send if idle => self.submit_prompt(false),
            Action::Queue if !idle => self.submit_prompt(false),
            Action::Priority if !idle => self.submit_prompt(true),
            Action::Stop if !idle => Input::Cancel,
            Action::Promote(i) | Action::Remove(i) if !idle => {
                self.composer.clear();
                match (action, self.followups.remove(i)) {
                    (Action::Promote(_), Some(text)) => Input::Promote(text),
                    _ => Input::None,
                }
            }
            _ => Input::None,
        }
    }
}
