//! Process-wide output plus diagnostics for this chat’s active Auto selection.
use super::{Interaction, clean, theme::Palette};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};
use std::collections::VecDeque;
use tokio::sync::watch;

// Never prefill issue reports: even a single warning can contain private paths.
const NEW_ISSUE: &str = "https://github.com/zachgrayio/freehands/issues/new";

pub(super) struct Warnings {
    pub log: watch::Receiver<VecDeque<u8>>,
    pub open: bool,
    providers: String,
    from_end: u16,
    pub body: Rect,
    copy: Rect,
    issue: Rect,
    #[cfg(test)]
    pub opened: Option<&'static str>,
}
impl Default for Warnings {
    fn default() -> Self {
        Self {
            log: crate::ui::capture::subscribe(),
            open: false,
            providers: String::new(),
            from_end: 0,
            body: Rect::default(),
            copy: Rect::default(),
            issue: Rect::default(),
            #[cfg(test)]
            opened: None,
        }
    }
}
impl Warnings {
    pub fn available(&self) -> bool {
        !self.providers.is_empty() || !self.log.borrow().is_empty()
    }

    pub fn set_providers(&mut self, failures: &[String]) {
        self.providers = if failures.is_empty() {
            String::new()
        } else {
            let reasons = failures.join("\n");
            clean(&format!(
                "Auto skipped these providers:\n{reasons}\nCheck /settings or repair the installation and restart Freehands."
            ))
        };
    }

    fn text(&self) -> String {
        let bytes: Vec<_> = self.log.borrow().iter().copied().collect();
        let mut text = clean(&String::from_utf8_lossy(&bytes));
        if !self.providers.is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&self.providers);
        }
        text
    }

    fn open_link(&mut self, url: &'static str) {
        #[cfg(not(test))]
        tokio::task::spawn_blocking(move || {
            if let Err(error) = webbrowser::open(url) {
                eprintln!("Could not open {url}: {error}");
            }
        });
        #[cfg(test)]
        {
            self.opened = Some(url);
        }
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
                MouseEventKind::Down(MouseButton::Left)
                    if self.issue.contains(Position::new(m.column, m.row)) =>
                {
                    interaction.notify("Opening GitHub. No warnings included.");
                    self.open_link(NEW_ISSUE);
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
        let title = if screen.width >= 50 && self.providers.is_empty() {
            " Warnings · stdout / stderr "
        } else {
            " Warnings "
        };
        let copy = if screen.width >= 32 {
            " Copy to clipboard "
        } else {
            " Copy "
        };
        let hints = if screen.width >= 56 {
            " ↑↓ scroll · End latest · F5/Esc close "
        } else if screen.width >= 28 {
            " Esc close "
        } else {
            ""
        };
        let block = Block::bordered()
            .border_style(p.warn)
            .title(title)
            .title_bottom(hints);
        let area = block.inner(screen);
        self.body = area;
        f.render_widget(block, screen);
        let mut button = |label: &str, y: u16, left: &str| {
            let width = label.len() as u16;
            if area.is_empty() || area.width < width + Line::from(left).width() as u16 {
                return Rect::default();
            }
            let rect = Rect::new(area.right() - width, y, width, 1);
            f.render_widget(label.fg(p.base).bg(p.accent).bold(), rect);
            rect
        };
        self.copy = button(copy, screen.y, title);
        self.issue = button(" Submit Issue ", area.bottom(), hints);
        if area.is_empty() {
            return;
        }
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
