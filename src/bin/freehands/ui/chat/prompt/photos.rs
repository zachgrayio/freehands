//! A marker is just text unless it has a live clipboard payload in this draft.
//! Never interpret pasted paths, data URLs or labels as authority to read files.
use super::{Key, Prompt};
use crate::ui::chat::feed::images::Thumbnail;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageEncoder, RgbaImage, codecs::png::PngEncoder};
use ratatui::layout::Rect;
use ratatui_textarea::CursorMove;

pub(in crate::ui::chat) struct Photo {
    pub label: String,
    url: String,
    pub preview: Thumbnail,
    pub area: Option<Rect>,
}

impl Prompt {
    pub(in crate::ui::chat) fn paste_image(&mut self) -> Result<()> {
        ensure!(
            !["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
                .iter()
                .any(|name| std::env::var_os(name).is_some()),
            "Clipboard images require a local session"
        );
        let image = arboard::Clipboard::new()?
            .get_image()
            .context("No image on clipboard")?;
        ensure!(
            image.width <= 8192 && image.height <= 8192 && image.width * image.height <= 16 << 20,
            "Clipboard image too large (16 MP maximum)"
        );
        self.attach(
            RgbaImage::from_raw(
                image.width as u32,
                image.height as u32,
                image.bytes.into_owned(),
            )
            .context("Invalid clipboard image")?,
        )
    }

    pub(in crate::ui::chat) fn attach(&mut self, image: RgbaImage) -> Result<()> {
        self.sync_photos();
        ensure!(self.photos.len() < 8, "Up to 8 images per message");
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(
            &image,
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )?;
        ensure!(png.len() <= 8 << 20, "Clipboard PNG exceeds 8 MiB");
        let url = format!("data:image/png;base64,{}", STANDARD.encode(png));
        ensure!(
            url.len() + self.photos.iter().map(|p| p.url.len()).sum::<usize>() <= 24 << 20,
            "Attachments exceed 24 MiB"
        );
        let label = (1..)
            .map(|n| format!("[Image {n}]"))
            .find(|s| !self.area.lines().iter().any(|l| l.contains(s)))
            .expect("finite draft");
        self.area.insert_str(&label);
        self.photos.push(Photo {
            label,
            url,
            preview: Thumbnail::new(DynamicImage::ImageRgba8(image)),
            area: None,
        });
        self.layout = None;
        self.close();
        self.sync_photos();
        Ok(())
    }
    pub(in crate::ui::chat) fn sync_photos(&mut self) {
        if self.photos.is_empty() {
            return;
        }
        let draft = self.area.lines().join("\n");
        self.photos.retain(|p| draft.contains(&p.label));
        self.photos.sort_by_key(|p| draft.find(&p.label));
    }
    pub(in crate::ui::chat) fn take_photos(&mut self, text: &str) -> Vec<(usize, String)> {
        self.photos
            .drain(..)
            .filter_map(|p| Some((text.find(&p.label)? + p.label.len(), p.url)))
            .collect()
    }
    // Cross or delete the whole marker with one keystroke. Selections and
    // ordinary text (even a literal [Image 1]) retain normal editing rules.
    pub(super) fn photo_key(&mut self, key: Key) -> bool {
        if self.photos.is_empty()
            || self.area.is_selecting()
            || !matches!(key, Key::Backspace | Key::Left | Key::Right | Key::Delete)
        {
            return false;
        }
        let cursor = self.area.cursor();
        let (row, col) = (cursor.0, cursor.1);
        let line = &self.area.lines()[row];
        let at = line.char_indices().nth(col).map_or(line.len(), |(i, _)| i);
        let backwards = matches!(key, Key::Left | Key::Backspace);
        let Some(photo) = self.photos.iter().find(|p| {
            if backwards {
                line[..at].ends_with(&p.label)
            } else {
                line[at..].starts_with(&p.label)
            }
        }) else {
            return false;
        };
        let n = photo.label.len();
        if key != Key::Delete {
            for _ in 0..n {
                self.area.move_cursor(if backwards {
                    CursorMove::Back
                } else {
                    CursorMove::Forward
                });
            }
        }
        if matches!(key, Key::Backspace | Key::Delete) {
            self.area.delete_str(n);
        }
        true
    }
}
