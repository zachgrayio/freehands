//! Terminal-only previews. The feed retains source and measured height, but
//! only visible rows keep encoded graphics. Run at most one decoder per feed.
mod decode;
use super::{Feed, Kind, Row};
use crate::ui::chat::theme::Palette;
use decode::Source;
use ratatui::prelude::*;
use ratatui_image::{
    picker::Picker,
    sliced::{SlicedImage, SlicedProtocol},
};
use std::{collections::HashMap, path::Path, sync::Arc};

pub(super) struct Preview {
    source: Source,
    width: u16,
    pub height: u16,
}

impl Preview {
    fn new(source: Source) -> Self {
        Self {
            source,
            width: 0,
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
            Some(_) if self.width == 0 => "Rendering SVG…",
            Some(text) => text,
            None => "",
        }
    }
}

struct Job {
    index: usize,
    width: u16,
    result: tokio::task::JoinHandle<Option<SlicedProtocol>>,
}

#[derive(Default)]
pub(super) struct Images {
    picker: Option<Picker>,
    root: Option<Arc<Path>>,
    job: Option<Job>,
    cache: HashMap<usize, SlicedProtocol>,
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
        if preview.width == area.width {
            if preview.height == 0 {
                return;
            }
            if self.cache.contains_key(&index) {
                self.visible.push((index, area, cut));
                return;
            }
        }
        if self.job.is_none()
            && let Some(picker) = self.picker.clone()
        {
            let source = preview.source.clone();
            let width = area.width;
            self.job = Some(Job {
                index,
                width,
                result: tokio::task::spawn_blocking(move || source.encode(&picker, width)),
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
            preview.width = job.width;
            preview.height = result.as_ref().map_or(0, |p| p.size().height);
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
        picker: Option<Picker>,
        cwd: &Path,
        trusted: bool,
    ) {
        self.images.picker = picker;
        self.image_workspace(cwd, trusted);
    }
    pub(in crate::ui::chat) fn image_workspace(&mut self, cwd: &Path, trusted: bool) {
        self.images.root = (trusted && self.images.picker.is_some()).then(|| cwd.into());
    }

    pub(in crate::ui::chat) fn paint_images(&mut self, f: &mut Frame, p: Palette) {
        let images = &mut self.images;
        images
            .cache
            .retain(|index, _| images.visible.iter().any(|(row, _, _)| row == index));
        for (index, mut area, cut) in images.visible.drain(..) {
            let image = &images.cache[&index];
            if image.size().width > area.width {
                continue;
            }
            area.width = image.size().width;
            // A terminal graphics command can cover many cells. Don't issue
            // it over a dialog, selection or notification painted on top.
            let buf = f.buffer_mut();
            if area
                .positions()
                .any(|pos| buf[pos].bg != p.base || buf[pos].symbol() != " ")
            {
                continue;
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
}

#[cfg(test)]
mod tests;
