//! A Ratatui frame rendered on ZGUI's device. No window, adapter or queue of our own.
use glyphon::{
    Attrs, Buffer, Cache, Color, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache,
    TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use ratatui::{
    buffer::Buffer as Grid,
    style::{Color as Ink, Modifier},
};
use zgui::surface::{SurfaceRenderCx, wgpu};

pub const CELL: f32 = 9.;
pub const LINE: f32 = 21.;

pub struct Painter {
    device: wgpu::Device,
    fonts: FontSystem,
    cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    renderer: TextRenderer,
    text: Buffer,
}

// The spike uses RGB foreground and bold on a single dark background.
fn spans(grid: &Grid) -> Vec<(String, Attrs<'static>)> {
    let mut spans = Vec::<(String, Attrs)>::new();
    for (index, row) in grid.content.chunks(grid.area.width as usize).enumerate() {
        if index > 0 {
            spans.last_mut().unwrap().0.push('\n');
        }
        let mut skip = 0;
        for cell in row {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            skip = cell.symbol().width().saturating_sub(1);
            let mut attrs = Attrs::new().family(Family::Monospace);
            if let Ink::Rgb(r, g, b) = cell.fg {
                attrs = attrs.color(Color::rgb(r, g, b));
            }
            if cell.modifier.contains(Modifier::BOLD) {
                attrs = attrs.weight(Weight::BOLD);
            }
            match spans.last_mut() {
                Some((s, a)) if a == &attrs => s.push_str(cell.symbol()),
                _ => spans.push((cell.symbol().to_owned(), attrs)),
            }
        }
    }
    spans
}

use unicode_width::UnicodeWidthStr;

impl Painter {
    pub fn new(cx: &SurfaceRenderCx<'_>) -> Self {
        let device = cx.device;
        let cache = Cache::new(device);
        let viewport = Viewport::new(device, &cache);
        let mut atlas = TextAtlas::new(device, cx.queue, &cache, cx.texture.format());
        let renderer = TextRenderer::new(&mut atlas, device, Default::default(), None);
        let mut fonts = FontSystem::new();
        let mut text = Buffer::new(&mut fonts, Metrics::new(15., LINE));
        text.set_wrap(Wrap::None);
        Self {
            device: device.clone(),
            fonts,
            cache: SwashCache::new(),
            viewport,
            atlas,
            renderer,
            text,
        }
    }

    pub fn draw(&mut self, cx: &SurfaceRenderCx<'_>, grid: &Grid) {
        if self.device != *cx.device {
            *self = Self::new(cx);
        }
        let (width, height) = (cx.size.width, cx.size.height);
        self.viewport.update(cx.queue, Resolution { width, height });
        self.text
            .set_metrics(Metrics::new(15. * cx.scale, LINE * cx.scale));
        self.text.set_monospace_width(Some(CELL * cx.scale));
        self.text.set_size(Some(width as f32), Some(height as f32));
        let runs = spans(grid);
        self.text.set_rich_text(
            runs.iter().map(|(s, a)| (s.as_str(), a.clone())),
            &Attrs::new().family(Family::Monospace),
            Shaping::Advanced,
            None,
        );
        self.text.shape_until_scroll(&mut self.fonts, false);
        let area = TextArea {
            buffer: &self.text,
            left: 0.,
            top: 0.,
            scale: 1.,
            bounds: TextBounds::default(),
            default_color: Color::rgb(92, 255, 138),
            custom_glyphs: &[],
        };
        if let Err(e) = self.renderer.prepare(
            cx.device,
            cx.queue,
            &mut self.fonts,
            &mut self.atlas,
            &self.viewport,
            [area],
            &mut self.cache,
        ) {
            eprintln!("Could not prepare grid: {e}");
            return;
        }
        let mut encoder = cx.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: cx.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 2. / 255.,
                            g: 8. / 255.,
                            b: 3. / 255.,
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if let Err(e) = self.renderer.render(&self.atlas, &self.viewport, &mut pass) {
                eprintln!("Could not render grid: {e}");
            }
        }
        cx.queue.submit([encoder.finish()]);
        self.atlas.trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_cells_do_not_shift_the_next_column() {
        let mut grid = Grid::empty(ratatui::layout::Rect::new(0, 0, 4, 2));
        grid.set_string(0, 0, "界ab", ratatui::style::Style::default());
        grid.set_string(0, 1, "test", ratatui::style::Style::default().bold());
        let runs = spans(&grid);
        assert_eq!(runs[0].0, "界ab\n");
        assert_eq!(runs[1].0, "test");
    }
}
