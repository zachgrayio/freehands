//! Keep only painted cells for immutable feed rows. Content is independent of
//! absolute screen coordinates. Fold controls and overlays are never cached.
use super::{Frame, Palette, Rect};
use ratatui::buffer::Cell;

const CELL_BUDGET: usize = 32 * 1024;
const CLIPPED_BUDGET: usize = 8192;

#[derive(Default)]
pub(super) struct Cache {
    key: Option<(Palette, u16, u16)>,
    slots: Vec<Slot>,
    // A very tall paragraph can otherwise require wrapping thousands of
    // off-screen lines just to display the same clipped portion again.
    clipped: Slot,
    max_rows: usize,
    #[cfg(test)]
    pub(super) hits: usize,
}

#[derive(Default)]
struct Slot {
    key: Option<(usize, usize, u16)>,
    cells: Vec<Cell>,
    indent: u16,
}

impl Cache {
    pub(super) fn configure(&mut self, area: Rect, palette: Palette) {
        let key = Some((palette, area.width, area.height));
        if self.key == key {
            return;
        }
        let rows = CELL_BUDGET / usize::from(area.width);
        // On wide terminals leave room for wrapped rows rather than
        // spending the entire budget on one-line slots. Reserve at least
        // one screen of slots when possible, and reuse them on replacement.
        let height = usize::from(area.height);
        let slots = (2 * height).min((rows / 4).max(height)).min(rows).min(512);
        self.slots.clear();
        self.slots.resize_with(slots, Slot::default);
        self.max_rows = (rows / slots.max(1)).min(8);
        self.clipped.key = None;
        self.key = key;
    }

    pub(super) fn paint(
        &mut self,
        frame: &mut Frame,
        rect: Rect,
        index: usize,
        cut: usize,
        render: impl FnOnce(&mut Frame) -> u16,
    ) -> u16 {
        let width = usize::from(rect.width);
        let len = width * usize::from(rect.height);
        let slot = if cut >= 128 && len <= CLIPPED_BUDGET {
            &mut self.clipped
        } else if usize::from(rect.height) <= self.max_rows && !self.slots.is_empty() {
            let i = index % self.slots.len();
            &mut self.slots[i]
        } else {
            return render(frame);
        };
        let key = Some((index, cut, rect.height));
        if slot.key == key {
            #[cfg(test)]
            {
                self.hits += 1;
            }
            let buf = frame.buffer_mut();
            for (row, src) in rect.rows().zip(slot.cells.chunks_exact(width)) {
                let start = buf.index_of(row.x, row.y);
                buf.content[start..start + width].clone_from_slice(src);
            }
            return slot.indent;
        }
        slot.indent = render(frame);
        slot.cells.clear();
        slot.cells.reserve_exact(len);
        let buf = frame.buffer_mut();
        for row in rect.rows() {
            let start = buf.index_of(row.x, row.y);
            slot.cells
                .extend_from_slice(&buf.content[start..start + width]);
        }
        slot.key = key;
        slot.indent
    }
}
