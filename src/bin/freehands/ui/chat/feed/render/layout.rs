//! Scroll in logical rows plus an offset into the first wrapped row. Neither
//! following the tail nor changing width requires the height of the history.
use super::{Fold, Kind, Palette, Range, Rect, Row, Scroll, cache};

#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Anchor {
    row: usize,
    cut: usize,
}

#[derive(Default)]
pub(in crate::ui::chat::feed) struct Window {
    // None follows the tail. Search has an independent window.
    top: Option<Anchor>,
    pending: isize,
    jump: bool,
}

impl Window {
    pub(in crate::ui::chat::feed) fn scroll(&mut self, movement: Scroll, height: u16) {
        let page = height.saturating_sub(1).max(1) as isize;
        let by = match movement {
            Scroll::Lines(n) => n,
            Scroll::PageUp => -page,
            Scroll::PageDown => page,
            Scroll::First | Scroll::Latest => {
                self.top = matches!(movement, Scroll::First).then(Anchor::default);
                self.pending = 0;
                self.jump = height != 0;
                return;
            }
        };
        self.pending = self.pending.saturating_add(by);
        self.jump |= self.pending.unsigned_abs() >= usize::from(height.div_ceil(2));
    }
    pub(super) fn scrolled(&self) -> bool {
        self.top.is_some()
    }
}

pub(super) struct Segment {
    pub index: usize,
    pub cut: usize,
    pub offset: u16,
    pub height: u16,
}

#[derive(Default)]
pub(in crate::ui::chat::feed) struct Viewport {
    pub(super) area: Rect,
    pub(super) window: Window,
    pub(in crate::ui::chat::feed) reveal: Option<(Range<usize>, usize)>,
    pub(super) visible: Vec<Segment>,
    pub(super) cache: cache::Cache,
    // Direct-mapped by logical row. Width changes discard at most a few
    // screens of heights; folding does not invalidate any later rows.
    heights: Vec<Option<(usize, usize)>>,
    #[cfg(test)]
    pub(super) measured: usize,
}

impl Viewport {
    pub(in crate::ui::chat::feed) fn invalidate(&mut self, index: usize) {
        if !self.heights.is_empty() {
            let slot = index % self.heights.len();
            self.heights[slot] = None;
        }
    }
    pub(in crate::ui::chat::feed) fn reflow(&mut self) {
        self.heights.clear();
        self.visible.clear();
    }
    pub(super) fn pin(&mut self) {
        self.window.top = self.visible.first().map(|s| Anchor {
            row: s.index,
            cut: s.cut,
        });
    }
    pub(super) fn update(
        &mut self,
        lines: &[Row],
        folds: &mut [Fold],
        area: Rect,
        p: Palette,
        search: Option<(&[usize], &mut Window)>,
    ) -> bool {
        // A different slot count changes the modulus. Never leave an old
        // measurement of a mutable fold in a slot invalidate() cannot reach.
        if self.area.width != area.width || self.area.height != area.height {
            self.heights.clear();
        }
        self.area = area;
        let height = usize::from(area.height);
        self.heights.resize((4 * height).clamp(64, 2048), None);
        let (rows, window) = match search {
            Some((rows, window)) => (Some(rows), window),
            None => (None, &mut self.window),
        };
        let len = rows.map_or(lines.len(), <[usize]>::len);
        // Use the feed row as the key, not its position in a filtered result.
        let index = |i: usize| rows.map_or(i, |r| r[i]);
        let mut measure = |i: usize| {
            let id = index(i);
            let slot = id % self.heights.len();
            if let Some((cached, h)) = self.heights[slot]
                && cached == id
            {
                return h;
            }
            #[cfg(test)]
            {
                self.measured += 1;
            }
            let row = &lines[id];
            let h = if let Kind::Fold(id) = row.kind {
                folds[id].layout(area.width)
            } else if let Kind::Image(image) = &row.kind
                && let Some(rows) = image.rows()
            {
                usize::from(rows)
            } else {
                let (prefix, body) = row.view(p, area.width);
                body.line_count(area.width.saturating_sub(prefix.width() as u16))
                    .max(1)
            };
            self.heights[slot] = Some((id, h));
            h
        };
        let end = Anchor { row: len, cut: 0 };
        let mut tail = None;
        let mut top = match window.top {
            Some(mut a) if a.row < len => {
                a.cut = a.cut.min(measure(a.row).saturating_sub(1));
                a
            }
            _ => *tail.insert(end.back(height, &mut measure)),
        };
        let by = std::mem::take(&mut window.pending);
        if by < 0 {
            top = top.back(by.unsigned_abs(), &mut measure);
        } else if by > 0 {
            top = top.forward(by as usize, len, &mut measure);
        }
        if rows.is_none()
            && let Some((range, offset)) = self.reveal.take()
            && !range.is_empty()
            && range.end <= len
        {
            let first = Anchor {
                row: range.start,
                // A disclosure and a resize may arrive in the same frame.
                cut: offset.min(measure(range.start).saturating_sub(1)),
            };
            let last = Anchor {
                row: range.end,
                cut: 0,
            }
            .back(height, &mut measure);
            top = top.max(last).min(first);
        }
        // Only check the tail if it could fit. In particular, don't measure
        // incoming output while the user is reading older history.
        // Hidden tasks take no physical rows. A tail anchor may span
        // arbitrarily many logical rows; never pin it by logical length.
        if tail.is_some() || len - top.row <= height {
            let bottom = tail.unwrap_or_else(|| end.back(height, &mut measure));
            top = top.min(bottom);
            window.top = (top < bottom).then_some(top);
        } else {
            window.top = Some(top);
        }
        self.visible.clear();
        let mut offset = 0;
        let mut cut = top.cut;
        for i in top.row..len {
            let h = (measure(i) - cut).min(height - offset);
            if h == 0 {
                cut = 0;
                continue;
            }
            self.visible.push(Segment {
                index: index(i),
                cut,
                offset: offset as u16,
                height: h as u16,
            });
            offset += h;
            if offset == height {
                break;
            }
            cut = 0;
        }
        std::mem::take(&mut window.jump)
    }
}

impl Anchor {
    fn back(mut self, mut n: usize, height: &mut impl FnMut(usize) -> usize) -> Self {
        while n > self.cut && self.row > 0 {
            n -= self.cut;
            self.row -= 1;
            self.cut = height(self.row);
        }
        self.cut = self.cut.saturating_sub(n);
        self
    }
    fn forward(
        mut self,
        mut n: usize,
        len: usize,
        height: &mut impl FnMut(usize) -> usize,
    ) -> Self {
        while self.row < len {
            let left = height(self.row) - self.cut;
            if n < left {
                self.cut += n;
                break;
            }
            n -= left;
            self.row += 1;
            self.cut = 0;
        }
        self
    }
}
