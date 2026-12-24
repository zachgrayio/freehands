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

// A scale change can affect row count even if both pixel limits are capped.
#[derive(Clone, Copy, PartialEq)]
struct Layout {
    bounds: Size,
    scale: f32,
}

pub(super) struct Preview {
    source: Source,
    layout: Option<Layout>,
    pub height: u16,
}

impl Preview {
    fn new(source: Source) -> Self {
        Self {
            source,
            layout: None,
            height: 0,
        }
    }
    pub fn svg(&self) -> Option<&str> {
        match &self.source {
            Source::Svg(s) => Some(s),
            Source::File(..) => None,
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

enum Prepared {
    Console(ConsoleImage),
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
    visible: Option<Vec<(usize, Rect, usize)>>,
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

    pub fn begin_frame(&mut self) {
        self.visible = Some(Vec::new());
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
        if preview.layout == Some(layout) {
            if preview.height == 0 {
                return;
            }
            if self.cache.contains_key(&index) {
                self.visible
                    .get_or_insert_default()
                    .push((index, area, cut));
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
        if let Some(Row {
            kind: Kind::Image(preview),
            ..
        }) = lines.get_mut(index)
        {
            preview.layout = Some(job.layout);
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
            match prepared {
                Prepared::Console(image) => {
                    kitty.extend(image.kitty);
                    image.paint(f, p, area, cut);
                }
                #[cfg(feature = "gui")]
                Prepared::Native(bitmap, _) => {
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
