//! Inline previews. The feed retains source and measured height, but
//! only visible rows keep encoded graphics. Run at most one decoder per feed.
mod console;
mod decode;
mod svg;
use super::{Feed, Kind, Row};
use crate::ui::{
    chat::theme::Palette,
    host::{Graphics, ImageTarget},
};
use console::ConsoleImage;
use decode::Source;
use ratatui::prelude::*;
use std::{collections::HashMap, path::Path, sync::Arc};

pub(super) const ZOOM_MIN: u16 = 25;
pub(super) const ZOOM_MAX: u16 = 400;
const ZOOM_STOPS: &[u16] = &[25, 33, 50, 67, 75, 100, 125, 150, 200, 250, 300, 400];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ImageZoom {
    #[default]
    Fit,
    Percent(u16),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ImageView {
    pub zoom: ImageZoom,
    pub pan_x: i32,
    pub pan_y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ViewMetrics {
    pub fit_percent: u16,
    pub max_pan: (i32, i32),
    pub viewport: Size,
}

impl ImageView {
    pub fn effective_percent(self, metrics: Option<ViewMetrics>) -> u16 {
        match self.zoom {
            ImageZoom::Percent(pct) => pct,
            ImageZoom::Fit => metrics.map_or(100, |m| m.fit_percent.max(1)),
        }
    }

    pub fn zoom_in(&mut self, metrics: Option<ViewMetrics>) {
        let current = self.effective_percent(metrics);
        let next = ZOOM_STOPS
            .iter()
            .copied()
            .find(|&stop| stop > current)
            .unwrap_or(ZOOM_MAX);
        self.set_percent(next, current);
    }

    pub fn zoom_out(&mut self, metrics: Option<ViewMetrics>) {
        let current = self.effective_percent(metrics);
        let next = ZOOM_STOPS
            .iter()
            .rev()
            .copied()
            .find(|&stop| stop < current)
            .unwrap_or(ZOOM_MIN);
        self.set_percent(next, current);
    }

    fn set_percent(&mut self, next: u16, previous: u16) {
        if previous > 0 && next != previous {
            let ratio = f64::from(next) / f64::from(previous);
            self.pan_x = (f64::from(self.pan_x) * ratio).round() as i32;
            self.pan_y = (f64::from(self.pan_y) * ratio).round() as i32;
        }
        self.zoom = ImageZoom::Percent(next.clamp(ZOOM_MIN, ZOOM_MAX));
    }

    pub fn reset_fit(&mut self) {
        self.zoom = ImageZoom::Fit;
        self.pan_x = 0;
        self.pan_y = 0;
    }

    pub fn set_native(&mut self) {
        self.zoom = ImageZoom::Percent(100);
        self.pan_x = 0;
        self.pan_y = 0;
    }

    pub fn pan(&mut self, dx: i32, dy: i32, metrics: Option<ViewMetrics>) {
        let Some(metrics) = metrics else {
            return;
        };
        let (max_x, max_y) = metrics.max_pan;
        self.pan_x = self.pan_x.saturating_add(dx).clamp(-max_x, max_x);
        self.pan_y = self.pan_y.saturating_add(dy).clamp(-max_y, max_y);
    }

    pub fn clamp_pan(&mut self, metrics: ViewMetrics) {
        let (max_x, max_y) = metrics.max_pan;
        self.pan_x = self.pan_x.clamp(-max_x, max_x);
        self.pan_y = self.pan_y.clamp(-max_y, max_y);
    }
}

// A scale change can affect row count even if both pixel limits are capped.
#[derive(Clone, Copy, PartialEq)]
struct Layout {
    bounds: Size,
    scale: f32,
    view: Option<ImageView>,
}

pub(super) struct Preview {
    source: Source,
    pub link: Option<String>,
    layout: Option<Layout>,
    pub height: u16,
}

impl Preview {
    fn new(source: Source) -> Self {
        Self {
            source,
            link: None,
            layout: None,
            height: 0,
        }
    }
    pub fn svg(&self) -> Option<&str> {
        match &self.source {
            Source::Svg(s) => Some(s),
            Source::File(..) | Source::Thumbnail(_) => None,
        }
    }
    // An untried file needs one visible row to schedule its lazy decode.
    // Once it fails the Markdown caption is the entire fallback.
    pub fn rows(&self) -> Option<u16> {
        if self.height != 0 {
            Some(self.height)
        } else if self.svg().is_none() {
            Some(u16::from(self.layout.is_none()))
        } else {
            None
        }
    }
    pub fn fallback(&self) -> &str {
        match self.svg() {
            Some(_) if self.layout.is_none() => "Rendering SVG…",
            Some(text) => text,
            None => "",
        }
    }
}

enum PreparedKind {
    Console(ConsoleImage),
    #[cfg(feature = "gui")]
    Native(freehands_gui::Bitmap, Size),
}

struct Prepared {
    kind: PreparedKind,
    metrics: ViewMetrics,
}

impl Prepared {
    fn console(image: ConsoleImage, metrics: ViewMetrics) -> Self {
        Self {
            kind: PreparedKind::Console(image),
            metrics,
        }
    }

    #[cfg(feature = "gui")]
    fn native(bitmap: freehands_gui::Bitmap, size: Size, metrics: ViewMetrics) -> Self {
        Self {
            kind: PreparedKind::Native(bitmap, size),
            metrics,
        }
    }

    fn size(&self) -> Size {
        match &self.kind {
            PreparedKind::Console(image) => image.size(),
            #[cfg(feature = "gui")]
            PreparedKind::Native(_, size) => *size,
        }
    }
}

struct Job {
    index: usize,
    layout: Layout,
    result: tokio::task::JoinHandle<Option<Prepared>>,
}

#[derive(Default)]
pub(super) struct Images {
    pub(super) target: Option<ImageTarget>,
    pub(super) root: Option<Arc<Path>>,
    job: Option<Job>,
    cache: HashMap<usize, Prepared>,
    visible: Option<Vec<(usize, Rect, usize)>>,
}

pub(super) fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "svg"
            )
        })
}

impl Images {
    pub fn width(&self, index: usize) -> u16 {
        self.cache.get(&index).map_or(0, |image| image.size().width)
    }
    pub fn metrics(&self, index: usize) -> Option<ViewMetrics> {
        self.cache.get(&index).map(|image| image.metrics)
    }
    pub fn enabled(&self) -> bool {
        self.root.is_some() && self.target.is_some()
    }
    pub fn file(&self, url: &str, base: Option<&Path>) -> Option<Preview> {
        self.target.as_ref()?;
        let root = self.root.as_ref()?;
        let path;
        let name = if let Some(base) = base {
            path = super::local::resolve(root, base, url)?;
            path.to_str()?
        } else {
            url
        };
        let mut preview = Preview::new(Source::file(root, name)?);
        preview.link = Some(url.to_owned());
        Some(preview)
    }
    pub fn viewer_file(&self, name: &str) -> Option<Preview> {
        self.target.as_ref()?;
        let root = self.root.as_ref()?;
        let mut preview = Preview::new(Source::viewer_file(root, name)?);
        preview.link = Some(name.to_owned());
        Some(preview)
    }
    pub fn svg(&self, text: &str) -> Option<Preview> {
        (self.enabled() && text.len() <= decode::MAX_SVG)
            .then(|| Preview::new(Source::Svg(text.into())))
    }

    pub fn begin_frame(&mut self) {
        self.visible = Some(Vec::new());
    }

    pub fn request(
        &mut self,
        index: usize,
        preview: &Preview,
        mut area: Rect,
        cut: usize,
        view: Option<ImageView>,
    ) {
        if area.is_empty() {
            return;
        }
        let Some(target) = &self.target else {
            return;
        };
        let fullscreen = view.is_some();
        let layout = match target {
            ImageTarget::Console(picker) => {
                let cell = picker.font_size();
                Layout {
                    bounds: if fullscreen {
                        Size::new(
                            area.width.min(3840 / cell.width),
                            area.height.min(2160 / cell.height),
                        )
                    } else {
                        Size::new(area.width.min(1440 / cell.width), 36.min(800 / cell.height))
                    },
                    scale: 1.,
                    view,
                }
            }
            #[cfg(feature = "gui")]
            ImageTarget::Native(grid) => Layout {
                bounds: if fullscreen {
                    grid.viewer_bounds(area)
                } else {
                    grid.image_bounds(area)
                },
                scale: grid.scale,
                view,
            },
        };
        let place_centered = |area: Rect, size: Size| {
            let mut out = area;
            out.x += out.width.saturating_sub(size.width) / 2;
            out.y += out.height.saturating_sub(size.height) / 2;
            out.width = out.width.min(size.width);
            out.height = out.height.min(size.height);
            out
        };
        if preview.layout == Some(layout) {
            if preview.height == 0 {
                return;
            }
            if let Some(prepared) = self.cache.get(&index) {
                if fullscreen {
                    area = place_centered(area, prepared.size());
                }
                self.visible
                    .get_or_insert_default()
                    .push((index, area, cut));
                return;
            }
        }
        // Keep the previous zoom/pan frame visible while re-encoding so zoom
        // and pan steps don't flicker back to "Loading image…".
        if fullscreen && let Some(prepared) = self.cache.get(&index) {
            self.visible.get_or_insert_default().push((
                index,
                place_centered(area, prepared.size()),
                cut,
            ));
        }
        if self.job.is_none() {
            let source = preview.source.clone();
            let target = target.clone();
            self.job = Some(Job {
                index,
                layout,
                result: tokio::task::spawn_blocking(move || {
                    source.encode(&target, layout.bounds, layout.view)
                }),
            });
        }
    }

    pub fn fullscreen(
        &mut self,
        f: &mut Frame,
        area: Rect,
        preview: &Preview,
        view: ImageView,
        p: Palette,
    ) {
        self.request(0, preview, area, 0, Some(view));
        if self.cache.contains_key(&0) {
            return;
        }
        if self.job.is_some() {
            f.render_widget("Loading image…".fg(p.muted), area);
        } else if preview.height == 0 {
            f.render_widget("Cannot preview this image".fg(p.error), area);
        }
    }

    pub fn hide(&mut self) {
        // The console releases Kitty uploads when the viewer takes over.
        self.cache.clear();
    }

    pub async fn loaded(&mut self, lines: &mut [Row]) -> usize {
        let Some(job) = &mut self.job else {
            return std::future::pending().await;
        };
        let result = (&mut job.result).await.ok().flatten();
        let index = job.index;
        if let Some(Row {
            kind: Kind::Image(preview),
            ..
        }) = lines.get_mut(index)
        {
            preview.layout = Some(job.layout);
            preview.height = result.as_ref().map_or(0, |image| image.size().height);
            if let Some(image) = result {
                self.cache.insert(index, image);
            }
        }
        self.job = None;
        index
    }
}

impl Feed {
    pub(in crate::ui::chat) fn preview_pastes(&self) -> bool {
        match &self.images.target {
            Some(ImageTarget::Console(picker)) => {
                picker.protocol_type() != ratatui_image::picker::ProtocolType::Halfblocks
            }
            #[cfg(feature = "gui")]
            Some(ImageTarget::Native(_)) => true,
            None => false,
        }
    }
    pub(in crate::ui::chat) fn configure_images(
        &mut self,
        target: Option<ImageTarget>,
        cwd: &Path,
        trusted: bool,
    ) {
        self.images.target = target;
        self.image_workspace(cwd, trusted);
    }
    pub(in crate::ui::chat) fn image_workspace(&mut self, cwd: &Path, trusted: bool) {
        self.images.root = trusted.then(|| cwd.into());
    }

    #[cfg(feature = "gui")]
    pub(in crate::ui::chat) fn image_size(&mut self, size: freehands_gui::GridSize) {
        if let Some(ImageTarget::Native(current)) = &mut self.images.target {
            *current = size;
        }
    }

    pub(in crate::ui::chat) fn paint_images(
        &mut self,
        f: &mut Frame,
        p: Palette,
        graphics: &mut Graphics,
    ) {
        let images = &mut self.images;
        // No feed draw means a full-screen modal, not an empty viewport.
        let Some(visible) = images.visible.take() else {
            return;
        };
        images
            .cache
            .retain(|index, _| visible.iter().any(|(row, _, _)| row == index));
        let mut kitty = Vec::new();
        for (index, area, cut) in visible {
            let Some(prepared) = images.cache.get_mut(&index) else {
                continue;
            };
            match &mut prepared.kind {
                PreparedKind::Console(image) => {
                    kitty.extend(image.kitty);
                    image.paint(f, p, area, cut);
                }
                #[cfg(feature = "gui")]
                PreparedKind::Native(bitmap, _) => {
                    graphics.images.push(freehands_gui::Placement {
                        bitmap: bitmap.clone(),
                        area,
                        cut: cut as u16,
                    });
                }
            }
        }
        graphics.kitty = Some(kitty);
    }
}

#[cfg(test)]
mod tests;

/// Clipboard previews are already small and decoded. Keep their encoded
/// placements separate from feed indices and reuse them until a resize.
pub(in crate::ui::chat) struct Thumbnail {
    source: Source,
    cached: Option<(Size, Prepared)>,
}
impl Thumbnail {
    pub(in crate::ui::chat) fn new(pic: image::DynamicImage) -> Self {
        Self {
            source: Source::Thumbnail(Arc::new(pic.thumbnail(320, 200))),
            cached: None,
        }
    }
    pub(in crate::ui::chat) fn paint(
        &mut self,
        feed: &Feed,
        f: &mut Frame,
        p: Palette,
        graphics: &mut Graphics,
        mut area: Rect,
    ) {
        let Some(target) = &feed.images.target else {
            return;
        };
        let bounds = match target {
            ImageTarget::Console(_) => area.as_size(),
            #[cfg(feature = "gui")]
            ImageTarget::Native(grid) => grid.viewer_bounds(area),
        };
        if !self.cached.as_ref().is_some_and(|(b, _)| *b == bounds) {
            self.cached = self
                .source
                .encode(target, bounds, None)
                .map(|img| (bounds, img));
        }
        let Some((_, prepared)) = &mut self.cached else {
            return;
        };
        let size = prepared.size();
        area.x += area.width.saturating_sub(size.width) / 2;
        area.y += area.height.saturating_sub(size.height) / 2;
        area.width = area.width.min(size.width);
        area.height = area.height.min(size.height);
        match &mut prepared.kind {
            PreparedKind::Console(image) => {
                graphics.kitty.get_or_insert_default().extend(image.kitty);
                image.paint(f, p, area, 0);
            }
            #[cfg(feature = "gui")]
            PreparedKind::Native(bitmap, _) => graphics.images.push(freehands_gui::Placement {
                bitmap: bitmap.clone(),
                area,
                cut: 0,
            }),
        }
    }
}
