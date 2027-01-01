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
    sync::{Arc, OnceLock},
};

const MAX_FILE: u64 = 8 << 20;
pub(super) const MAX_SVG: usize = 512 << 10;

type RasterCache = Arc<OnceLock<Option<Arc<DynamicImage>>>>;

#[derive(Clone)]
pub(super) enum Source {
    File(Arc<Path>, Arc<str>, Option<RasterCache>),
    Svg(Arc<str>),
    Thumbnail(Arc<DynamicImage>),
}

pub(super) struct Plan {
    pub virt_w: u32,
    pub virt_h: u32,
    pub out_w: u32,
    pub out_h: u32,
    pub top_left_x: u32,
    pub top_left_y: u32,
    pub metrics: super::ViewMetrics,
}

pub(super) fn plan(
    src_w: f64,
    src_h: f64,
    viewport: Size,
    view: Option<super::ImageView>,
) -> Option<Plan> {
    if src_w <= 0.0 || src_h <= 0.0 || viewport.width == 0 || viewport.height == 0 {
        return None;
    }
    let vp_w = u32::from(viewport.width);
    let vp_h = u32::from(viewport.height);
    let fit_scale = (f64::from(vp_w) / src_w).min(f64::from(vp_h) / src_h);
    if !fit_scale.is_finite() || fit_scale <= 0.0 {
        return None;
    }
    let fit_percent = (fit_scale * 100.0).round().clamp(1.0, f64::from(u16::MAX)) as u16;
    let scale = match view {
        None
        | Some(super::ImageView {
            zoom: super::ImageZoom::Fit,
            ..
        }) => fit_scale,
        Some(super::ImageView {
            zoom: super::ImageZoom::Percent(pct),
            ..
        }) => f64::from(pct.clamp(super::ZOOM_MIN, super::ZOOM_MAX)) / 100.0,
    };
    let virt_w = (src_w * scale).round().max(1.0) as u32;
    let virt_h = (src_h * scale).round().max(1.0) as u32;
    let out_w = virt_w.min(vp_w);
    let out_h = virt_h.min(vp_h);
    let overflow_x = virt_w.saturating_sub(out_w);
    let overflow_y = virt_h.saturating_sub(out_h);
    let max_pan_x = overflow_x.div_ceil(2) as i32;
    let max_pan_y = overflow_y.div_ceil(2) as i32;
    let (pan_x, pan_y) = view.map_or((0, 0), |v| {
        (
            v.pan_x.clamp(-max_pan_x, max_pan_x),
            v.pan_y.clamp(-max_pan_y, max_pan_y),
        )
    });
    let top_left_x =
        ((i64::from(overflow_x) / 2) + i64::from(pan_x)).clamp(0, i64::from(overflow_x)) as u32;
    let top_left_y =
        ((i64::from(overflow_y) / 2) + i64::from(pan_y)).clamp(0, i64::from(overflow_y)) as u32;
    Some(Plan {
        virt_w,
        virt_h,
        out_w,
        out_h,
        top_left_x,
        top_left_y,
        metrics: super::ViewMetrics {
            fit_percent,
            max_pan: (max_pan_x, max_pan_y),
            viewport,
        },
    })
}

impl Source {
    pub(super) fn file(root: &Arc<Path>, url: &str) -> Option<Self> {
        Self::file_with_cache(root, url, None)
    }

    pub(super) fn viewer_file(root: &Arc<Path>, url: &str) -> Option<Self> {
        Self::file_with_cache(root, url, Some(Arc::new(OnceLock::new())))
    }

    fn file_with_cache(root: &Arc<Path>, url: &str, cache: Option<RasterCache>) -> Option<Self> {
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
        Some(Self::File(root.clone(), url.into(), cache))
    }

    pub(super) fn encode(
        &self,
        target: &ImageTarget,
        bounds: Size,
        view: Option<super::ImageView>,
    ) -> Option<Prepared> {
        match target {
            ImageTarget::Console(picker) => {
                let (image, metrics) = self.terminal_image_view(picker, bounds, view)?;
                ConsoleImage::new(picker, image).map(|img| Prepared::console(img, metrics))
            }
            #[cfg(feature = "gui")]
            ImageTarget::Native(grid) => {
                let filter = if view.is_some() {
                    FilterType::Triangle
                } else {
                    FilterType::Lanczos3
                };
                let (image, metrics) = self.decode_view(bounds, filter, view)?;
                let size = Size::new(image.width() as u16, image.height() as u16);
                let bitmap = freehands_gui::Bitmap::new(size, image.into_rgba8().into_raw())?;
                Some(Prepared::native(
                    bitmap,
                    Size::new(grid.columns(size.width), grid.rows(size.height)),
                    metrics,
                ))
            }
        }
    }

    #[cfg(test)]
    pub(super) fn terminal_image(&self, picker: &Picker, bounds: Size) -> Option<DynamicImage> {
        self.terminal_image_view(picker, bounds, None)
            .map(|(img, _)| img)
    }

    fn terminal_image_view(
        &self,
        picker: &Picker,
        bounds: Size,
        view: Option<super::ImageView>,
    ) -> Option<(DynamicImage, super::ViewMetrics)> {
        let cell = picker.font_size();
        let pixels = Size::new(
            bounds.width.saturating_mul(cell.width),
            bounds.height.saturating_mul(cell.height),
        );
        let (image, metrics) = self.decode_view(pixels, FilterType::Triangle, view)?;
        // ratatui-image's iTerm2 slicer stretches to the supplied cell area
        // even with Fit. Pad partial cells before passing the natural size.
        let size = Resize::natural_size(&image, cell);
        Some((Resize::Crop(None).resize(&image, cell, size, None), metrics))
    }

    fn decode_view(
        &self,
        size: Size,
        filter: FilterType,
        view: Option<super::ImageView>,
    ) -> Option<(DynamicImage, super::ViewMetrics)> {
        if size.width == 0 || size.height == 0 {
            return None;
        }
        match self {
            Self::Svg(source) => svg::render_view(source, size, view),
            Self::Thumbnail(pic) => Some((
                pic.thumbnail(u32::from(size.width), u32::from(size.height)),
                super::ViewMetrics::default(),
            )),
            Self::File(root, name, cache) => {
                let is_svg = name.to_ascii_lowercase().ends_with(".svg");
                if is_svg {
                    let bytes = read_file(root, Path::new(&**name), MAX_SVG as u64)?;
                    return svg::render_view(std::str::from_utf8(&bytes).ok()?, size, view);
                }
                let decoded = if let Some(slot) = cache {
                    slot.get_or_init(|| {
                        let bytes = read_file(root, Path::new(&**name), MAX_FILE)?;
                        raster(bytes).map(Arc::new)
                    })
                    .as_ref()?
                    .clone()
                } else {
                    let bytes = read_file(root, Path::new(&**name), MAX_FILE)?;
                    Arc::new(raster(bytes)?)
                };
                if view.is_none() {
                    let (w, h) = (u32::from(size.width), u32::from(size.height));
                    let out = if decoded.width() > w || decoded.height() > h {
                        decoded.resize(w, h, filter)
                    } else {
                        (*decoded).clone()
                    };
                    return Some((out, super::ViewMetrics::default()));
                }
                let src_w = f64::from(decoded.width());
                let src_h = f64::from(decoded.height());
                let plan = plan(src_w, src_h, size, view)?;
                let out = if plan.top_left_x == 0
                    && plan.top_left_y == 0
                    && plan.out_w == plan.virt_w
                    && plan.out_h == plan.virt_h
                {
                    if plan.out_w == decoded.width() && plan.out_h == decoded.height() {
                        (*decoded).clone()
                    } else {
                        decoded.resize_exact(plan.out_w, plan.out_h, filter)
                    }
                } else {
                    let x0 = ((f64::from(plan.top_left_x) * src_w) / f64::from(plan.virt_w))
                        .floor()
                        .min(src_w - 1.0) as u32;
                    let y0 = ((f64::from(plan.top_left_y) * src_h) / f64::from(plan.virt_h))
                        .floor()
                        .min(src_h - 1.0) as u32;
                    let x1 = ((f64::from(plan.top_left_x + plan.out_w) * src_w)
                        / f64::from(plan.virt_w))
                    .ceil()
                    .clamp(f64::from(x0 + 1), src_w) as u32;
                    let y1 = ((f64::from(plan.top_left_y + plan.out_h) * src_h)
                        / f64::from(plan.virt_h))
                    .ceil()
                    .clamp(f64::from(y0 + 1), src_h) as u32;
                    decoded
                        .crop_imm(x0, y0, x1 - x0, y1 - y0)
                        .resize_exact(plan.out_w, plan.out_h, filter)
                };
                Some((out, plan.metrics))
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
