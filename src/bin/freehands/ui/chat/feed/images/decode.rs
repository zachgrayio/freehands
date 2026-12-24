//! Local-only image inputs. All file I/O, decoding and protocol encoding
//! happens on a blocking worker, never in the UI event loop.
use super::super::local::read_file;
use super::{ConsoleImage, Prepared, svg};
use crate::ui::host::ImageTarget;
use image::{DynamicImage, ImageFormat, ImageReader, Limits, imageops::FilterType};
use ratatui::layout::Size;
use ratatui_image::{Resize, picker::Picker};
use std::{
    io::Cursor,
    path::{Component, Path},
    sync::Arc,
};

const MAX_FILE: u64 = 8 << 20;
pub(super) const MAX_SVG: usize = 512 << 10;

#[derive(Clone)]
pub(super) enum Source {
    File(Arc<Path>, Arc<str>),
    Svg(Arc<str>),
}

impl Source {
    pub(super) fn file(root: &Arc<Path>, url: &str) -> Option<Self> {
        // Reject URLs, UNC paths, drive letters, streams and parent traversal
        // before touching the filesystem (including on Windows).
        let path = Path::new(url);
        if url.contains(':')
            || url.starts_with(['/', '\\'])
            || !path
                .components()
                .all(|c| matches!(c, Component::CurDir | Component::Normal(_)))
            || !super::supported(path)
        {
            return None;
        }
        Some(Self::File(root.clone(), url.into()))
    }

    pub(super) fn encode(&self, target: &ImageTarget, bounds: Size) -> Option<Prepared> {
        match target {
            ImageTarget::Console(picker) => {
                let image = self.terminal_image(picker, bounds)?;
                ConsoleImage::new(picker, image).map(Prepared::Console)
            }
            #[cfg(feature = "gui")]
            ImageTarget::Native(grid) => {
                let image = self.decode(bounds, FilterType::Lanczos3)?;
                let size = Size::new(image.width() as u16, image.height() as u16);
                let bitmap = freehands_gui::Bitmap::new(size, image.into_rgba8().into_raw())?;
                Some(Prepared::Native(
                    bitmap,
                    Size::new(grid.columns(size.width), grid.rows(size.height)),
                ))
            }
        }
    }

    pub(super) fn terminal_image(&self, picker: &Picker, bounds: Size) -> Option<DynamicImage> {
        let cell = picker.font_size();
        let pixels = Size::new(bounds.width * cell.width, bounds.height * cell.height);
        let image = self.decode(pixels, FilterType::Triangle)?;
        // ratatui-image's iTerm2 slicer stretches to the supplied cell area
        // even with Fit. Pad partial cells before passing the natural size.
        let size = Resize::natural_size(&image, cell);
        Some(Resize::Crop(None).resize(&image, cell, size, None))
    }

    fn decode(&self, size: Size, filter: FilterType) -> Option<DynamicImage> {
        if size.width == 0 || size.height == 0 {
            return None;
        }
        match self {
            Self::Svg(source) => svg::render(source, size),
            Self::File(root, name) => {
                let is_svg = name.to_ascii_lowercase().ends_with(".svg");
                let bytes = read_file(
                    root,
                    Path::new(&**name),
                    if is_svg { MAX_SVG as u64 } else { MAX_FILE },
                )?;
                if is_svg {
                    svg::render(std::str::from_utf8(&bytes).ok()?, size)
                } else {
                    let image = raster(bytes)?;
                    let (w, h) = (u32::from(size.width), u32::from(size.height));
                    Some(if image.width() > w || image.height() > h {
                        image.resize(w, h, filter)
                    } else {
                        image
                    })
                }
            }
        }
    }
}

fn raster(bytes: Vec<u8>) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format()?,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 << 20);
    reader.limits(limits);
    reader.decode().ok()
}
