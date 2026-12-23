//! Inline previews. The feed retains source and measured height, but
//! only visible rows keep encoded graphics. Run at most one decoder per feed.
mod decode;
use super::{Feed, Kind, Row};
use crate::ui::{
    chat::theme::Palette,
    host::{Graphics, ImageTarget},
};
use decode::Source;
use ratatui::prelude::*;
use ratatui_image::sliced::{SlicedImage, SlicedProtocol};
use std::{collections::HashMap, path::Path, sync::Arc};

// A scale change can affect row count even if both pixel limits are capped.
#[derive(Default, Clone, Copy, PartialEq)]
struct Layout {
    bounds: Size,
    scale: f32,
}

pub(super) struct Preview {
    source: Source,
    layout: Layout,
    pub height: u16,
}

impl Preview {
    fn new(source: Source) -> Self {
        Self {
            source,
            layout: Layout::default(),
            height: 0,
        }
    }
    pub fn svg(&self) -> Option<&str> {
        match &self.source {
            Source::Svg(s) => Some(s),
            Source::File(..) => None,
        }
    }
    pub fn fallback(&self) -> &str {
        match self.svg() {
            Some(_) if self.layout.bounds.width == 0 => "Rendering SVG…",
            Some(text) => text,
            None => "",
        }
    }
}

enum Prepared {
    Console(SlicedProtocol),
    #[cfg(feature = "gui")]
    Native(freehands_gui::Bitmap, u16),
}

impl Prepared {
    fn height(&self) -> u16 {
        match self {
            Self::Console(image) => image.size().height,
            #[cfg(feature = "gui")]
            Self::Native(_, rows) => *rows,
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
    target: Option<ImageTarget>,
    root: Option<Arc<Path>>,
    job: Option<Job>,
    cache: HashMap<usize, Prepared>,
    visible: Vec<(usize, Rect, usize)>,
}

impl Images {
    pub fn enabled(&self) -> bool {
        self.root.is_some()
    }
    pub fn file(&self, url: &str) -> Option<Preview> {
        Some(Preview::new(Source::file(self.root.as_ref()?, url)?))
    }
    pub fn svg(&self, text: &str) -> Option<Preview> {
        (self.enabled() && text.len() <= decode::MAX_SVG)
            .then(|| Preview::new(Source::Svg(text.into())))
    }

    pub fn request(&mut self, index: usize, preview: &Preview, area: Rect, cut: usize) {
        if area.is_empty() {
            return;
        }
        let Some(target) = &self.target else {
            return;
        };
        let layout = match target {
            ImageTarget::Console(picker) => {
                let cell = picker.font_size();
                Layout {
                    bounds: Size::new(area.width.min(1440 / cell.width), 36.min(800 / cell.height)),
                    scale: 1.,
                }
            }
            #[cfg(feature = "gui")]
            ImageTarget::Native(grid) => Layout {
                bounds: grid.image_bounds(area),
                scale: grid.scale,
            },
        };
        if preview.layout == layout {
            if preview.height == 0 {
                return;
            }
            if self.cache.contains_key(&index) {
                self.visible.push((index, area, cut));
                return;
            }
        }
        if self.job.is_none() {
            let source = preview.source.clone();
            let target = target.clone();
            self.job = Some(Job {
                index,
                layout,
                result: tokio::task::spawn_blocking(move || source.encode(&target, layout.bounds)),
            });
        }
    }

    pub async fn loaded(&mut self, lines: &mut [Row]) -> usize {
        let Some(job) = &mut self.job else {
            return std::future::pending().await;
        };
        let result = (&mut job.result).await.ok().flatten();
        let index = job.index;
        if let Kind::Image(preview) = &mut lines[index].kind {
            preview.layout = job.layout;
            preview.height = result.as_ref().map_or(0, Prepared::height);
            if let Some(image) = result {
                self.cache.insert(index, image);
            }
        }
        self.job = None;
        index
    }
}

impl Feed {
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
        self.images.root = (trusted && self.images.target.is_some()).then(|| cwd.into());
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
        _graphics: &mut Graphics,
    ) {
        let images = &mut self.images;
        images
            .cache
            .retain(|index, _| images.visible.iter().any(|(row, _, _)| row == index));
        for (index, area, cut) in images.visible.drain(..) {
            match &images.cache[&index] {
                Prepared::Console(image) => paint_console(f, p, image, area, cut),
                #[cfg(feature = "gui")]
                Prepared::Native(bitmap, _) => {
                    _graphics.images.push(freehands_gui::Placement {
                        bitmap: bitmap.clone(),
                        area,
                        cut: cut as u16,
                    });
                }
            }
        }
    }
}

fn paint_console(f: &mut Frame, p: Palette, image: &SlicedProtocol, mut area: Rect, cut: usize) {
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

#[cfg(test)]
mod tests;
