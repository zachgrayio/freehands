//! Local-only image inputs. All file I/O, decoding and protocol encoding
//! happens on a blocking worker, never in the UI event loop.
use super::Prepared;
use crate::ui::host::ImageTarget;
use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbaImage, imageops::FilterType};
use ratatui::layout::Size;
use ratatui_image::{Resize, picker::Picker, sliced::SlicedProtocol};
use resvg::{tiny_skia, usvg};
use std::{
    fs,
    io::{Cursor, Read},
    path::{Component, Path},
    sync::{Arc, LazyLock},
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
            || !matches!(
                path.extension()?.to_str()?.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "svg"
            )
        {
            return None;
        }
        Some(Self::File(root.clone(), url.into()))
    }

    pub(super) fn encode(&self, target: &ImageTarget, bounds: Size) -> Option<Prepared> {
        match target {
            ImageTarget::Console(picker) => {
                let image = self.terminal_image(picker, bounds)?;
                SlicedProtocol::new(picker, image, None)
                    .ok()
                    .map(Prepared::Console)
            }
            #[cfg(feature = "gui")]
            ImageTarget::Native(grid) => {
                let image = self.decode(bounds, FilterType::Lanczos3)?;
                let size = Size::new(image.width() as u16, image.height() as u16);
                let bitmap = freehands_gui::Bitmap::new(size, image.into_rgba8().into_raw())?;
                Some(Prepared::Native(bitmap, grid.rows(size.height)))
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
            Self::Svg(source) => svg(source, size),
            Self::File(root, name) => {
                let is_svg = name.to_ascii_lowercase().ends_with(".svg");
                let bytes = read_file(
                    root,
                    Path::new(&**name),
                    if is_svg { MAX_SVG as u64 } else { MAX_FILE },
                )?;
                if is_svg {
                    svg(std::str::from_utf8(&bytes).ok()?, size)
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

fn read_file(root: &Path, name: &Path, limit: u64) -> Option<Vec<u8>> {
    let root = root.canonicalize().ok()?;
    let mut file = root.clone();
    for part in name.components() {
        file.push(part);
        if file.symlink_metadata().ok()?.is_symlink() {
            return None;
        }
    }
    let file = file.canonicalize().ok()?;
    if !file.starts_with(root) || !file.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(file)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit as usize).then_some(bytes)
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

fn svg(source: &str, size: Size) -> Option<DynamicImage> {
    static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(usvg::FontdbResolver::system);
    let resolvers = usvg::Resolvers {
        font: &*FONTS,
        // An SVG must not pull in other files, nested documents or URLs.
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
    };
    let xml = usvg::roxmltree::Document::parse(source).ok()?;
    let options = usvg::Options {
        max_depth: 64,
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&xml, &options, &resolvers).ok()?;
    let scale = (f32::from(size.width) / tree.size().width())
        .min(f32::from(size.height) / tree.size().height());
    if !scale.is_finite() {
        return None;
    }
    let w = (tree.size().width() * scale).round().max(1.) as u32;
    let h = (tree.size().height() * scale).round().max(1.) as u32;
    let mut pixels = tiny_skia::Pixmap::new(w, h)?;
    pixels.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        // Map the SVG viewport onto the rounded pixel rectangle exactly.
        // A fractional last row would blend its background with the matte.
        tiny_skia::Transform::from_scale(
            w as f32 / tree.size().width(),
            h as f32 / tree.size().height(),
        ),
        &mut pixels.as_mut(),
    );
    Some(RgbaImage::from_raw(w, h, pixels.take())?.into())
}

#[test]
fn svg_background_fills_the_last_physical_pixel() {
    let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1080" height="340"><rect width="1080" height="340" fill="#17162b"/></svg>"##;
    let image = svg(source, Size::new(1181, 945)).expect("SVG").into_rgba8();
    assert_eq!(image.dimensions(), (1181, 372));
    assert_eq!(image.get_pixel(20, 371).0, [23, 22, 43, 255]);
}
