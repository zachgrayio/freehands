//! Terminal-specific uploads and slice redraws. Each decoded image owns its
//! redraw state, so a replacement always paints even at the same coordinates.
use crate::ui::chat::theme::Palette;
use ratatui::{buffer::CellDiffOption, prelude::*};
use ratatui_image::{
    Resize,
    picker::{Capability, Picker, ProtocolType},
    protocol::kitty::Kitty,
    sliced::{SlicedImage, SlicedProtocol},
};

pub(super) struct ConsoleImage {
    protocol: SlicedProtocol,
    pub kitty: Option<u32>,
    last_sixel: Option<(usize, Rect, Rect, usize)>,
}

impl ConsoleImage {
    pub fn new(picker: &Picker, pixels: image::DynamicImage) -> Option<Self> {
        // SlicedProtocol::new hides the random Kitty ID. Supply our own so
        // the console can release just this upload when it leaves the feed.
        let (protocol, kitty) = if picker.protocol_type() == ProtocolType::Kitty {
            let id = (uuid::Uuid::new_v4().as_u128() as u32).max(1);
            let size = Resize::natural_size(&pixels, picker.font_size());
            let compress = picker
                .capabilities()
                .contains(&Capability::KittyCompression);
            let image =
                Kitty::new(pixels, size, id, picker.tmux_detected(), compress, false).ok()?;
            (SlicedProtocol::Kitty(image), Some(id))
        } else {
            (SlicedProtocol::new(picker, pixels, None).ok()?, None)
        };
        Some(Self {
            protocol,
            kitty,
            last_sixel: None,
        })
    }

    pub fn size(&self) -> Size {
        self.protocol.size()
    }

    pub fn paint(&mut self, f: &mut Frame, p: Palette, mut area: Rect, cut: usize) {
        let image = &self.protocol;
        // The GUI draws below the grid's fills and text. Terminal graphics
        // would cover a dialog or selection, so omit obscured previews.
        if image.size().width > area.width {
            return;
        }
        area.width = image.size().width;
        let buf = f.buffer_mut();
        if area
            .positions()
            .any(|pos| buf[pos].bg != p.base || buf[pos].symbol() != " ")
        {
            return;
        }
        // SlicedSixel rebuilds a potentially very large DCS string per call.
        // Reuse pixels only on consecutive, unobscured frames with identical
        // clipping. Skip the first cell too: no payload to allocate or diff.
        if matches!(image, SlicedProtocol::Sixel(_)) {
            let current = (f.count(), f.area(), area, cut);
            let previous = self.last_sixel.replace(current);
            if previous == Some((f.count().wrapping_sub(1), f.area(), area, cut)) {
                let buf = f.buffer_mut();
                for pos in area.positions() {
                    buf[pos].set_diff_option(CellDiffOption::Skip);
                }
                return;
            }
        }
        if let SlicedProtocol::Sliced(rows) = image {
            // ratatui-image 12 overdraws iTerm2 slices clipped at both ends.
            // Bound the output by the visible rows, not the source height.
            for (rect, slice) in area.rows().zip(rows.iter().skip(cut)) {
                f.render_widget(ratatui_image::Image::new(slice), rect);
            }
        } else {
            f.render_widget(SlicedImage::new(image, (0, -(cut as i16)).into()), area);
        }
    }
}
