//! Click the input label or press Alt+Down to open the full provider list.
use super::{Composer, Event, Input, Key, KeyEventKind, Left, Mouse, NotebookView};
use crate::ui::shared::theme::Palette;
use ratatui::{
    prelude::*,
    widgets::{Block, Clear},
};

#[derive(Default)]
pub(super) struct Picker {
    cursor: Option<usize>,
    first: usize,
    area: Rect,
}

impl Composer {
    pub(in crate::ui::chat) fn controls(
        &mut self,
        f: &mut Frame,
        p: Palette,
        button: Rect,
        bar: Rect,
        idle: bool,
    ) {
        self.button = button;
        self.run = Rect::default();
        if !idle || button.is_empty() {
            self.picker.cursor = None;
            return;
        }
        if self.active() && bar.width >= 12 {
            self.run = Rect { width: 12, ..bar };
            self.check_label(f, p, bar);
        }
        let picker = &mut self.picker;
        let Some(cursor) = picker.cursor else { return };
        let count = self.modes.len() + 1;
        let height = count.min(10).min(bar.y.saturating_sub(2) as usize);
        if height == 0 {
            picker.cursor = None;
            return;
        }
        let width = f.area().right().saturating_sub(bar.x).min(36);
        let area = Rect::new(bar.x, bar.y - height as u16 - 2, width, height as u16 + 2);
        let block = Block::bordered()
            .title(" Input ")
            .border_style(p.edge)
            .bg(p.panel);
        picker.area = block.inner(area);
        picker.first = picker
            .first
            .min(cursor)
            .max((cursor + 1).saturating_sub(height))
            .min(count - height);
        f.render_widget(Clear, area);
        f.render_widget(block, area);
        for (i, row) in (picker.first..).zip(picker.area.rows()) {
            let label = if i == 0 {
                "Ask the agent".to_owned()
            } else {
                self.modes[i - 1].mode().label().to_owned()
            };
            let line = if cursor == i {
                format!(" ▸ {label}").fg(p.base).bg(p.accent)
            } else {
                format!("   {label}").fg(p.text)
            };
            f.render_widget(line, row);
        }
    }
    pub(in crate::ui::chat) fn pick(&mut self, event: &Event) -> Option<Input> {
        let picker = &mut self.picker;
        let cursor = picker.cursor?;
        let n = self.modes.len() + 1;
        let index = match event {
            Event::Mouse(m) if m.kind == Mouse::Down(Left) => picker
                .area
                .contains(Position::new(m.column, m.row))
                .then(|| picker.first + usize::from(m.row - picker.area.y)),
            Event::Mouse(m) if matches!(m.kind, Mouse::ScrollDown | Mouse::ScrollUp) => {
                picker.cursor = Some(if m.kind == Mouse::ScrollUp {
                    cursor.saturating_sub(1)
                } else {
                    (cursor + 1).min(n - 1)
                });
                return Some(Input::None);
            }
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                Key::Up | Key::Down => {
                    picker.cursor = Some((cursor + if k.code == Key::Up { n - 1 } else { 1 }) % n);
                    return Some(Input::None);
                }
                Key::Enter => Some(cursor),
                Key::Esc => None,
                _ => {
                    picker.cursor = None;
                    return None;
                }
            },
            _ => return Some(Input::None),
        };
        if let Some(index) = index {
            self.reset_check();
            self.selected = index
                .checked_sub(1)
                .and_then(|i| self.modes.get(i))
                .map(NotebookView::mode);
        }
        self.picker.cursor = None;
        Some(Input::None)
    }
    pub(super) fn open_picker(&mut self) {
        if !self.modes.is_empty() {
            self.picker.cursor = Some(
                self.modes
                    .iter()
                    .position(|v| Some(v.mode()) == self.selected)
                    .map_or(0, |i| i + 1),
            );
        }
    }
}
