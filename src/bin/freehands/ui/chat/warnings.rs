//! Read-only process-wide diagnostics. Keep scroll state local to each chat.
use super::{Interaction, clean, theme::Palette};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};
use std::collections::VecDeque;
use tokio::sync::watch;

pub(super) struct Warnings {
    pub log: watch::Receiver<VecDeque<u8>>,
    pub open: bool,
    from_end: u16,
    pub body: Rect,
    copy: Rect,
}
impl Default for Warnings {
    fn default() -> Self {
        Self {
            log: crate::ui::capture::subscribe(),
            open: false,
            from_end: 0,
            body: Rect::default(),
            copy: Rect::default(),
        }
    }
}
impl Warnings {
    pub fn available(&self) -> bool {
        !self.log.borrow().is_empty()
    }

    fn text(&self) -> String {
        let bytes: Vec<_> = self.log.borrow().iter().copied().collect();
        clean(&String::from_utf8_lossy(&bytes))
    }

    pub fn input(&mut self, event: Event, interaction: &mut Interaction) {
        interaction.selection.pane_drag(&event, &[self.body]);
        let delta = match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Esc | KeyCode::F(5) if k.kind == KeyEventKind::Press => {
                    self.open = false;
                    self.from_end = 0;
                    return;
                }
                KeyCode::Char('c' | 'C')
                    if k.kind == KeyEventKind::Press
                        && k.modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) =>
                {
                    interaction.copy(&self.text());
                    return;
                }
                KeyCode::Up => 1,
                KeyCode::Down => -1,
                KeyCode::PageUp => i32::from(self.body.height),
                KeyCode::PageDown => -i32::from(self.body.height),
                KeyCode::Home => i32::from(u16::MAX),
                KeyCode::End => -i32::from(u16::MAX),
                _ => return,
            },
            Event::Mouse(m) => match m.kind {
                MouseEventKind::Down(MouseButton::Left)
                    if self.copy.contains(Position::new(m.column, m.row)) =>
                {
                    interaction.copy(&self.text());
                    return;
                }
                MouseEventKind::ScrollUp => 3,
                MouseEventKind::ScrollDown => -3,
                _ => return,
            },
            _ => return,
        };
        self.from_end = (i32::from(self.from_end) + delta).clamp(0, i32::from(u16::MAX)) as u16;
    }

    pub fn draw(&mut self, f: &mut Frame, p: Palette) {
        let screen = f.area();
        let title = if screen.width >= 50 {
            " Warnings · stdout / stderr "
        } else {
            " Warnings "
        };
        let button = if screen.width >= 32 {
            " Copy to clipboard "
        } else {
            " Copy "
        };
        let block = Block::bordered()
            .border_style(p.warn)
            .title(title)
            .title_bottom(" ↑↓ scroll · End latest · F5/Esc close ");
        let area = block.inner(screen);
        self.body = area;
        f.render_widget(block, screen);
        let width = button.len() as u16;
        self.copy = if area.width > title.len() as u16 + width && !area.is_empty() {
            Rect::new(area.right() - width, screen.y, width, 1)
        } else {
            Rect::default()
        };
        if area.is_empty() {
            return;
        }
        f.render_widget(button.fg(p.base).bg(p.accent).bold(), self.copy);
        let text = self.text().replace('\t', "    ");
        let pane = Paragraph::new(text).wrap(Wrap { trim: false });
        let last = pane
            .line_count(area.width)
            .saturating_sub(area.height.into())
            .min(u16::MAX.into()) as u16;
        self.from_end = self.from_end.min(last);
        f.render_widget(pane.scroll((last - self.from_end, 0)), area);
    }
}
