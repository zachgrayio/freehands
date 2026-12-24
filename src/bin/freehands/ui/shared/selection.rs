//! Selection and clipboard ownership for chat and inspector buffers.
use super::{clean, theme::Palette};
use crossterm::event::{Event, MouseButton, MouseEventKind};
use ratatui::prelude::*;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(in crate::ui) struct Selection {
    // X11 clipboard ownership must outlive set_text.
    #[cfg(not(test))]
    pub(in crate::ui) clipboard: Option<arboard::Clipboard>,
    #[cfg(test)]
    pub(in crate::ui) clipboard: String,
    drag: Option<Drag>,
}

struct Drag {
    start: Position,
    end: Position,
    released: bool,
}

impl Drag {
    fn selection(&self, buf: &mut Buffer, p: Palette, area: Rect) -> String {
        let point = |pos: Position| {
            (
                pos.y.clamp(area.y, area.bottom() - 1),
                pos.x.clamp(area.x, area.right() - 1),
            )
        };
        let (a, b) = (point(self.start), point(self.end));
        let ((top, left), (bottom, right)) = (a.min(b), a.max(b));
        let mut text = String::new();
        for y in top..=bottom {
            let start = if y == top { left } else { area.x };
            let end = if y == bottom { right + 1 } else { area.right() };
            if self.released {
                if y > top {
                    text.push('\n')
                }
                // Skip continuation cells of wide terminal glyphs.
                let mut x = area.x;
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

impl Selection {
    pub(in crate::ui) fn cancel(&mut self) {
        self.drag = None;
    }

    pub(in crate::ui) fn begin(&mut self, pos: Position) {
        self.drag = Some(Drag {
            start: pos,
            end: pos,
            released: false,
        });
    }

    pub(in crate::ui) fn extend(&mut self, pos: Position) {
        if let Some(drag) = &mut self.drag {
            drag.end = pos;
        }
    }

    /// A click has no selection. Retain a released drag until the next paint.
    pub(in crate::ui) fn release_is_click(&mut self, pos: Position) -> bool {
        let Some(drag) = &mut self.drag else {
            return false;
        };
        if drag.start == pos {
            self.cancel();
            return true;
        }
        drag.end = pos;
        drag.released = true;
        false
    }

    #[cfg(not(test))]
    pub(in crate::ui) fn write_clipboard(&mut self, text: &str) -> Result<(), arboard::Error> {
        let clipboard = match &mut self.clipboard {
            Some(clipboard) => clipboard,
            None => self.clipboard.insert(arboard::Clipboard::new()?),
        };
        clipboard.set_text(text)
    }
    #[cfg(test)]
    pub(in crate::ui) fn write_clipboard(&mut self, text: &str) -> Result<(), arboard::Error> {
        self.clipboard = text.to_owned();
        Ok(())
    }
    pub(in crate::ui) fn copy_notice(&mut self, text: &str) -> String {
        match self.write_clipboard(text) {
            Ok(()) => "Copied to clipboard".into(),
            Err(e) => format!("Clipboard unavailable: {}", clean(&e.to_string())),
        }
    }
    /// Return the pane where a new drag started, for multi-pane views.
    pub(in crate::ui) fn pane_drag(&mut self, event: &Event, areas: &[Rect]) -> Option<Rect> {
        if let Event::Mouse(m) = event {
            let pos = Position::new(m.column, m.row);
            match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    self.cancel();
                    if let Some(pane) = areas.iter().find(|a| a.contains(pos)) {
                        self.begin(pos);
                        return Some(*pane);
                    }
                }
                MouseEventKind::Drag(MouseButton::Left) => self.extend(pos),
                MouseEventKind::Up(MouseButton::Left) => {
                    self.release_is_click(pos);
                }
                MouseEventKind::Moved => (),
                _ => self.drag = None,
            }
        } else {
            self.drag = None;
        }
        None
    }
    pub(in crate::ui) fn paint_selection(
        &mut self,
        buf: &mut Buffer,
        p: Palette,
        area: Rect,
    ) -> Option<String> {
        let drag = self.drag.as_ref()?;
        let area = area.intersection(buf.area);
        if area.is_empty() || drag.start == drag.end {
            return None;
        }
        let text = drag.selection(buf, p, area);
        if !drag.released {
            return None;
        }
        self.drag = None;
        (!text.is_empty()).then(|| self.copy_notice(&text))
    }
}
