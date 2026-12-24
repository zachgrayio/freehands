//! Full-resolution image placements travel with the grid that reserved their rows.
use super::{Grid, LINE, x, y};
use glyphon::{ContentType, CustomGlyph, RasterizedCustomGlyph, TextBounds};
use ratatui::layout::{Rect, Size};
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, PartialEq)]
pub struct GridSize {
    pub cells: (u16, u16),
    pub scale: f32,
    pub max_texture_dimension_2d: u32,
}

impl GridSize {
    /// Use the same rounded, absolute edges as the painter. Multiplying the
    /// rounded width of one cell accumulates error across the whole pane.
    pub fn image_bounds(self, area: Rect) -> Size {
        self.viewer_bounds(Rect { height: 36, ..area })
    }

    pub fn viewer_bounds(self, area: Rect) -> Size {
        let width = x(area.right().into(), self.scale) - x(area.left().into(), self.scale);
        let limit = self.max_texture_dimension_2d.min(3072) as u16;
        Size::new(
            (width as u16).min(limit),
            ((f32::from(area.height) * LINE * self.scale).floor() as u16)
                .min(2048)
                .min(limit),
        )
    }

    pub fn columns(self, width: u16) -> u16 {
        (f32::from(width) / (super::CELL * self.scale)).ceil() as u16
    }

    pub fn rows(self, height: u16) -> u16 {
        (f32::from(height) / (LINE * self.scale)).ceil() as u16
    }
}

#[derive(Default)]
pub struct GridFrame {
    pub buffer: Grid,
    pub base: Option<ratatui::style::Color>,
    pub images: Vec<Placement>,
    /// Hit areas in grid cells. Pointer motion stays local to the window.
    pub hints: Vec<(Rect, &'static str)>,
}

#[derive(Clone)]
pub struct Bitmap {
    size: Size,
    rgba: Arc<Vec<u8>>,
}

impl Bitmap {
    pub fn size(&self) -> Size {
        self.size
    }

    pub fn new(size: Size, rgba: Vec<u8>) -> Option<Self> {
        let len = usize::from(size.width) * usize::from(size.height);
        (len > 0 && len.checked_mul(4)? == rgba.len()).then(|| Self {
            size,
            rgba: Arc::new(rgba),
        })
    }
}

pub struct Placement {
    pub bitmap: Bitmap,
    pub area: Rect,
    pub cut: u16,
}

impl Placement {
    fn glyph(&self, scale: f32, id: u16) -> (CustomGlyph, TextBounds) {
        let bounds = TextBounds {
            left: x(self.area.left().into(), scale) as i32,
            right: x(self.area.right().into(), scale) as i32,
            top: y(self.area.top().into(), scale) as i32,
            bottom: y(self.area.bottom().into(), scale) as i32,
        };
        let glyph = CustomGlyph {
            id,
            left: bounds.left as f32,
            top: ((f32::from(self.area.y) - f32::from(self.cut)) * LINE * scale).round(),
            width: self.bitmap.size.width.into(),
            height: self.bitmap.size.height.into(),
            snap_to_physical_pixel: true,
            ..Default::default()
        };
        (glyph, bounds)
    }
}

// Glyphon caches by (u16 ID, width, height), not by content. ID zero is
// reserved for cell fills. Never reuse an ID while its atlas is alive, even
// when two sessions draw different pictures at the same size and position.
#[derive(Default)]
pub(super) struct Pictures(Vec<Weak<Vec<u8>>>);

impl Pictures {
    pub fn full(&self, incoming: usize) -> bool {
        self.0.len() + incoming > 4096
    }

    pub fn place(&mut self, image: &Placement, scale: f32) -> (CustomGlyph, TextBounds) {
        let pixels = Arc::downgrade(&image.bitmap.rgba);
        let index = self
            .0
            .iter()
            .rposition(|w| w.ptr_eq(&pixels))
            .unwrap_or_else(|| {
                self.0.push(pixels);
                self.0.len() - 1
            });
        image.glyph(scale, (index + 1) as u16)
    }

    pub fn rasterize(&self, id: u16, width: u16, height: u16) -> RasterizedCustomGlyph {
        let len = usize::from(width) * usize::from(height);
        if id == 0 {
            return RasterizedCustomGlyph {
                data: vec![255; len],
                content_type: ContentType::Mask,
            };
        }
        // Atlas growth re-requests even evicted previews. Glyphon requires
        // valid RGBA for them, but their IDs will never be drawn again.
        let data = self.0[usize::from(id - 1)]
            .upgrade()
            .map_or_else(|| vec![0; 4 * len], |rgba| (*rgba).clone());
        RasterizedCustomGlyph {
            data,
            content_type: ContentType::Color,
        }
    }
}
