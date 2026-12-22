//! Read-only process-wide diagnostics. Keep scroll state local to each chat.
use super::{clean, theme::Palette};
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseEventKind};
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
    page: u16,
}
impl Default for Warnings {
    fn default() -> Self {
        Self {
            log: crate::ui::capture::subscribe(),
            open: false,
            from_end: 0,
            page: 1,
        }
    }
}
impl Warnings {
    pub fn available(&self) -> bool {
        !self.log.borrow().is_empty()
    }

    pub fn input(&mut self, event: Event) {
        let delta = match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Esc | KeyCode::F(5) if k.kind == KeyEventKind::Press => {
                    self.open = false;
                    self.from_end = 0;
                    return;
                }
                KeyCode::Up => 1,
                KeyCode::Down => -1,
                KeyCode::PageUp => i32::from(self.page),
                KeyCode::PageDown => -i32::from(self.page),
                KeyCode::Home => i32::from(u16::MAX),
                KeyCode::End => -i32::from(u16::MAX),
                _ => return,
            },
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => 3,
                MouseEventKind::ScrollDown => -3,
                _ => return,
            },
            _ => return,
        };
        self.from_end = (i32::from(self.from_end) + delta).clamp(0, i32::from(u16::MAX)) as u16;
    }

    pub fn draw(&mut self, f: &mut Frame, p: Palette) {
        let block = Block::bordered()
            .border_style(p.warn)
            .title(" Warnings · stdout / stderr ")
            .title_bottom(" ↑↓ scroll · End latest · F5/Esc close ");
        let area = block.inner(f.area());
        f.render_widget(block, f.area());
        if area.is_empty() {
            return;
        }
        self.page = area.height;
        let bytes: Vec<_> = self.log.borrow().iter().copied().collect();
        let text = clean(&String::from_utf8_lossy(&bytes)).replace('\t', "    ");
        let pane = Paragraph::new(text).wrap(Wrap { trim: false });
        let last = pane
            .line_count(area.width)
            .saturating_sub(area.height.into())
            .min(u16::MAX.into()) as u16;
        self.from_end = self.from_end.min(last);
        f.render_widget(pane.scroll((last - self.from_end, 0)), area);
    }
}
