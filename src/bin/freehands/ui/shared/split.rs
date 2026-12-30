//! A right dock measured in terminal columns. Hit testing uses the exact
//! geometry painted by the last frame, including on a zoomed native surface.
use super::theme::Palette;
use crossterm::event::{MouseButton::Left, MouseEvent, MouseEventKind as Mouse};
use ratatui::{
    prelude::*,
    widgets::{Block, Clear},
};

// Match the workspace sidebar at base zoom. The separator occupies one column.
#[cfg(feature = "gui")]
use freehands_gui::SIDEBAR_COLUMNS;
#[cfg(not(feature = "gui"))]
const SIDEBAR_COLUMNS: u16 = 30;
const MIN_PANE: u16 = 28;
const MIN_DOCUMENT: u16 = 56;

#[derive(Default)]
pub(in crate::ui) struct Split {
    preferred: Option<u16>,
    hidden: bool,
    overlay: bool,
    drag: Option<Drag>,
    area: Rect,
    handle: Rect,
    pub pane: Rect,
}
struct Drag {
    start: u16,
    width: u16,
    moved: bool,
    preview: u16,
}

impl Split {
    pub fn toggle(&mut self) {
        self.drag = None;
        // Before layout the drawer could be either a dock or an overlay.
        // Toggle the logical state, not the geometry from the previous paint.
        if self.area.width == 0 || self.narrow() {
            self.overlay = !self.overlay;
        }
        if self.area.width == 0 || !self.narrow() {
            self.hidden = !self.hidden;
        }
    }
    pub fn cancel(&mut self) {
        self.drag = None;
    }
    fn narrow(&self) -> bool {
        self.area.width < MIN_DOCUMENT + MIN_PANE + 1
    }
    pub fn dismiss_overlay(&mut self) {
        self.overlay = false;
    }
    fn clamp(&self, width: u16) -> u16 {
        let limit = if self.narrow() {
            self.area.width.saturating_sub(1)
        } else {
            self.area.width - MIN_DOCUMENT - 1
        };
        width.max(MIN_PANE).min(limit)
    }
    pub fn layout(&mut self, area: Rect) -> Rect {
        if self.area.width != area.width {
            self.cancel();
        }
        self.area = area;
        if !self.narrow() {
            self.overlay = false;
        }
        let visible = if self.narrow() {
            self.overlay
        } else {
            !self.hidden
        };
        let mut width = if visible {
            self.clamp(self.preferred.unwrap_or(SIDEBAR_COLUMNS - 1))
        } else {
            0
        };
        if let Some(d) = &self.drag
            && d.moved
        {
            width = d.preview;
        }
        self.pane = Rect::new(area.right() - width, area.y, width, area.height);
        if width == 0 {
            let w = area.width.min(3);
            self.handle = Rect::new(
                area.right() - w,
                area.y + area.height.saturating_sub(1) / 2,
                w,
                area.height.min(1),
            );
            return area;
        }
        self.handle = Rect::new(self.pane.x - 1, area.y, 1, area.height);
        if self.narrow() {
            area
        } else {
            Rect {
                width: area.width - width - 1,
                ..area
            }
        }
    }
    /// Only the collapsed handle overlaps the document itself.
    pub fn restore_handle(&self) -> Rect {
        if self.pane.is_empty() {
            self.handle
        } else {
            Rect::default()
        }
    }
    pub fn draw(&self, f: &mut Frame, p: Palette) {
        let ink = if self.drag.is_some() {
            p.accent
        } else {
            p.edge
        };
        if self.pane.is_empty() {
            f.render_widget(" ‹ ".bg(p.panel).fg(p.accent), self.handle);
        } else {
            f.render_widget(Clear, self.pane);
            f.render_widget(Block::new().bg(p.base), self.pane);
            for row in self.handle.rows() {
                let grip = row.y == self.handle.y + self.handle.height / 2;
                let symbol = if grip {
                    "┊".fg(p.accent)
                } else {
                    "│".fg(ink)
                };
                f.render_widget(symbol.bg(p.base), row);
            }
        }
    }
    pub fn mouse(&mut self, m: MouseEvent) -> bool {
        match m.kind {
            Mouse::Down(Left) => {
                self.cancel();
                if !self.handle.contains(Position::new(m.column, m.row)) {
                    return false;
                }
                let width = self.pane.width;
                self.drag = Some(Drag {
                    start: m.column,
                    width,
                    moved: false,
                    preview: width,
                });
            }
            Mouse::Drag(Left) | Mouse::Up(Left) if self.drag.is_some() => {
                let mut d = self.drag.take().expect("drag in progress");
                if d.start != m.column {
                    d.moved = true;
                }
                if d.moved {
                    let requested = d.width.saturating_add(d.start).saturating_sub(m.column);
                    let threshold = if d.width == 0 {
                        3
                    } else if d.preview == 0 {
                        16
                    } else {
                        10
                    };
                    d.preview = if requested < threshold {
                        0
                    } else {
                        self.clamp(requested)
                    };
                }
                if m.kind == Mouse::Up(Left) {
                    if !d.moved {
                        self.toggle();
                    } else {
                        if self.narrow() {
                            self.overlay = d.preview != 0;
                        } else {
                            self.hidden = d.preview == 0;
                        }
                        if d.preview != 0 {
                            self.preferred = Some(d.preview);
                        }
                    }
                } else {
                    self.drag = Some(d);
                }
            }
            _ => return false,
        }
        true
    }
}

#[test]
fn toggle_before_first_layout_inverts_the_default_for_each_width() {
    for width in [60, 120] {
        let mut split = Split::default();
        let area = Rect::new(0, 0, width, 30);
        split.toggle();
        split.layout(area);
        assert_eq!(split.pane.is_empty(), width == 120);
        split.toggle();
        split.layout(area);
        assert_eq!(split.pane.is_empty(), width == 60);
    }
}
