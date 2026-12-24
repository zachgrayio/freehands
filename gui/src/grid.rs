//! A Ratatui frame rendered on ZGUI's device. No window, adapter or queue of our own.
use glyphon::{
    Attrs, Buffer, Cache, Color, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache,
    TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use glyphon::{ColorMode, CustomGlyph};
mod images;
pub use images::{Bitmap, GridFrame, GridSize, Placement};
use ratatui::{
    buffer::Buffer as Grid,
    style::{Color as Ink, Modifier},
};
use std::collections::HashMap;
use unicode_width::UnicodeWidthStr;
use zgui::surface::{SurfaceRenderCx, wgpu};

pub const CELL: f32 = 9.;
pub const LINE: f32 = 21.;
const BASE_FONT: u8 = 15;

// Shape once at the base size. Apply the zoom alongside the display's DPI
// scale so the glyphs, cell fills and column boundaries all move together.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Zoom(u8);
impl Default for Zoom {
    fn default() -> Self {
        Self(BASE_FONT)
    }
}
impl Zoom {
    pub fn factor(self) -> f32 {
        f32::from(self.0) / f32::from(BASE_FONT)
    }
    // The renderer rounds each boundary to a physical pixel, including at
    // fractional DPI. Check the estimated cell against those same edges.
    pub fn hit(self, px: f32, py: f32, dpi: f32) -> (u16, u16) {
        let scale = dpi * self.factor();
        let cell = |pos: f32, step: f32, edge: fn(usize, f32) -> f32| {
            let i = (pos / (step * scale)) as u16;
            if pos < edge(usize::from(i), scale) {
                i.saturating_sub(1)
            } else if pos >= edge(usize::from(i) + 1, scale) {
                i.saturating_add(1)
            } else {
                i
            }
        };
        (cell(px, CELL, x), cell(py, LINE, y))
    }
    pub fn shortcut(self, key: &str) -> Option<Self> {
        match key {
            "+" | "=" => Some(Self((self.0 + 1).min(36))),
            "-" | "/" => Some(Self((self.0 - 1).max(8))),
            "0" => Some(Self::default()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    JetBrains,
    Plex,
    System,
}

impl Face {
    pub const ALL: [Self; 3] = [Self::JetBrains, Self::Plex, Self::System];
    pub fn label(self) -> &'static str {
        match self {
            Self::JetBrains => "JetBrains Mono",
            Self::Plex => "IBM Plex Mono",
            Self::System => "System mono",
        }
    }
    pub fn initial() -> Self {
        let name = std::env::var("FREEHANDS_GUI_FONT").unwrap_or_default();
        Self::ALL
            .into_iter()
            .find(|face| face.label().eq_ignore_ascii_case(name.trim()))
            .unwrap_or(Self::JetBrains)
    }
}

fn fonts() -> FontSystem {
    let mut fonts = FontSystem::new();
    for data in [
        include_bytes!("../assets/JetBrainsMono-Regular.ttf").as_slice(),
        include_bytes!("../assets/JetBrainsMono-Bold.ttf").as_slice(),
        include_bytes!("../assets/IBMPlexMono-Regular.ttf").as_slice(),
        include_bytes!("../assets/IBMPlexMono-Bold.ttf").as_slice(),
    ] {
        fonts.db_mut().load_font_data(data.to_vec());
    }
    fonts
}

pub struct Painter {
    face: Face,
    device: wgpu::Device,
    fonts: FontSystem,
    cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    renderer: TextRenderer,
    pictures: images::Pictures,
    empty: Buffer,
    symbols: [HashMap<String, Buffer>; 4],
}

// Round absolute edges, not the advance: at 125% a column is 11.25 pixels.
fn x(col: usize, scale: f32) -> f32 {
    (col as f32 * CELL * scale).round()
}
fn y(row: usize, scale: f32) -> f32 {
    (row as f32 * LINE * scale).round()
}

// Emit solid mask glyphs before text so the cursor, selections, dialogs and
// color-coded diffs survive the trip through a transparent text renderer.
fn backgrounds(grid: &Grid, scale: f32, base: Ink) -> Vec<CustomGlyph> {
    let mut fills = Vec::new();
    let x = |i| x(i, scale);
    let y = |i| y(i, scale);
    for (line, row) in grid
        .content
        .chunks(usize::from(grid.area.width).max(1))
        .enumerate()
    {
        let mut start = 0;
        for cells in row.chunk_by(|a, b| a.bg == b.bg) {
            let end = start + cells.len();
            if let Ink::Rgb(r, g, b) = cells[0].bg
                && cells[0].bg != base
            {
                fills.push(CustomGlyph {
                    left: x(start),
                    top: y(line),
                    width: x(end) - x(start),
                    height: y(line + 1) - y(line),
                    color: Some(Color::rgb(r, g, b)),
                    snap_to_physical_pixel: true,
                    ..Default::default()
                });
            }
            start = end;
        }
        // Underlines are cell decorations, not part of the shaped glyph. Keep
        // spaces in the run and draw over any selection background.
        for (decoration, offset) in [
            (Modifier::UNDERLINED, 3.),
            (Modifier::CROSSED_OUT, LINE / 2.),
        ] {
            let ink = |c: &ratatui::buffer::Cell| c.modifier.contains(decoration).then_some(c.fg);
            let mut start = 0;
            for cells in row.chunk_by(|a, b| ink(a) == ink(b)) {
                let end = start + cells.len();
                if let Some(color) = ink(&cells[0]) {
                    fills.push(CustomGlyph {
                        left: x(start),
                        top: y(line + 1) - (offset * scale).round(),
                        width: x(end) - x(start),
                        height: scale.round().max(1.),
                        color: Some(foreground(color)),
                        snap_to_physical_pixel: true,
                        ..Default::default()
                    });
                }
                start = end;
            }
        }
    }
    fills
}

// A font's advance is not a terminal cell width. Shape each distinct cell once
// and place it by column, so fallback fonts and bold runs cannot move borders.
fn symbols(grid: &Grid, scale: f32) -> impl Iterator<Item = (TextBounds, &ratatui::buffer::Cell)> {
    grid.content
        .chunks(usize::from(grid.area.width).max(1))
        .enumerate()
        .flat_map(move |(row, cells)| {
            let mut next = 0;
            cells.iter().enumerate().filter_map(move |(col, cell)| {
                if col < next || cell.symbol() == " " {
                    return None;
                }
                next = col + cell.symbol().width();
                Some((
                    TextBounds {
                        left: x(col, scale) as i32,
                        right: x(next, scale) as i32,
                        top: y(row, scale) as i32,
                        bottom: y(row + 1, scale) as i32,
                    },
                    cell,
                ))
            })
        })
}

// Map ANSI colors to the xterm palette. Only Reset inherits the theme.
fn normalize(ink: Ink, fallback: Ink) -> Ink {
    use Ink::{
        Black, Blue, Cyan, DarkGray, Gray, Green, Indexed, LightBlue, LightCyan, LightGreen,
        LightMagenta, LightRed, LightYellow, Magenta, Red, Reset, Rgb, White, Yellow,
    };
    let index = match ink {
        Reset => return fallback,
        Rgb(..) => return ink,
        Indexed(n) => n,
        Black => 0,
        Red => 1,
        Green => 2,
        Yellow => 3,
        Blue => 4,
        Magenta => 5,
        Cyan => 6,
        Gray => 7,
        DarkGray => 8,
        LightRed => 9,
        LightGreen => 10,
        LightYellow => 11,
        LightBlue => 12,
        LightMagenta => 13,
        LightCyan => 14,
        White => 15,
    };
    match index {
        0..=15 => {
            const ANSI: [u32; 16] = [
                0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5,
                0x7f7f7f, 0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
            ];
            let [_, r, g, b] = ANSI[index as usize].to_be_bytes();
            Rgb(r, g, b)
        }
        16..=231 => {
            let level = |i: u8| if i == 0 { 0 } else { 55 + 40 * i };
            let n = index - 16;
            Rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        _ => {
            let n = 8 + (index - 232) * 10;
            Rgb(n, n, n)
        }
    }
}

fn foreground(ink: Ink) -> Color {
    match ink {
        Ink::Rgb(r, g, b) => Color::rgb(r, g, b),
        _ => Color::rgb(92, 255, 138),
    }
}

fn shape(fonts: &mut FontSystem, face: Face, symbol: &str, style: usize) -> Buffer {
    let mut text = Buffer::new_empty(Metrics::new(f32::from(BASE_FONT), LINE));
    text.set_wrap(Wrap::None);
    let mut attrs = Attrs::new().family(match face {
        Face::System => Family::Monospace,
        _ => Family::Name(face.label()),
    });
    if style & 2 != 0 {
        attrs = attrs.style(glyphon::Style::Italic);
    }
    if style & 1 != 0 {
        attrs = attrs.weight(Weight::BOLD);
    }
    text.set_text(symbol, &attrs, Shaping::Advanced, None);
    text.shape_until_scroll(fonts, false);
    text
}

fn base_color(frame: &GridFrame) -> Ink {
    if let Some(base @ Ink::Rgb(..)) = frame.base {
        return base;
    }
    // Fall back to the dominant RGB background so a top title bar (e.g.
    // Viewer or Warnings) never causes body fills to cover images below.
    let mut counts: Vec<(Ink, usize)> = Vec::new();
    for cell in &frame.buffer.content {
        if !matches!(cell.bg, Ink::Rgb(..)) {
            continue;
        }
        if let Some((_, count)) = counts.iter_mut().find(|(c, _)| *c == cell.bg) {
            *count += 1;
        } else {
            counts.push((cell.bg, 1));
        }
    }
    counts
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .map_or(Ink::Rgb(0, 0, 0), |(color, _)| color)
}

fn gpu_resources(cx: &SurfaceRenderCx<'_>) -> (Viewport, TextAtlas, TextRenderer) {
    let device = cx.device;
    let cache = Cache::new(device);
    let viewport = Viewport::new(device, &cache);
    let mut atlas = TextAtlas::with_color_mode(
        device,
        cx.queue,
        &cache,
        cx.texture.format(),
        ColorMode::Web,
    );
    let renderer = TextRenderer::new(&mut atlas, device, Default::default(), None);
    (viewport, atlas, renderer)
}

impl Painter {
    pub fn new(cx: &SurfaceRenderCx<'_>) -> Self {
        let (viewport, atlas, renderer) = gpu_resources(cx);
        Self {
            device: cx.device.clone(),
            fonts: fonts(),
            face: Face::JetBrains,
            cache: SwashCache::new(),
            viewport,
            atlas,
            renderer,
            pictures: Default::default(),
            empty: Buffer::new_empty(Metrics::new(f32::from(BASE_FONT), LINE)),
            symbols: Default::default(),
        }
    }

    pub fn draw(&mut self, cx: &SurfaceRenderCx<'_>, frame: &GridFrame, face: Face, scale: f32) {
        let grid = &frame.buffer;
        if self.device != *cx.device || self.pictures.full(frame.images.len()) {
            // A fresh ID namespace needs a new atlas, not new fonts or
            // reshaping. All CPU-side glyph caches are device independent.
            (self.viewport, self.atlas, self.renderer) = gpu_resources(cx);
            self.device = cx.device.clone();
            self.pictures = Default::default();
        }
        let (width, height) = (cx.size.width, cx.size.height);
        self.viewport.update(cx.queue, Resolution { width, height });
        // Keep only the current frame's working set after a large Unicode scroll.
        for cache in &mut self.symbols {
            if face != self.face || cache.len() > 2048 {
                cache.clear();
            }
        }
        self.face = face;
        // Only copy frames which require normalization. Use the active
        // theme's colors for Reset, rather than substituting Phosphor.
        let base = base_color(frame);
        let mut normalized;
        let grid = if grid.content.iter().any(|c| {
            !matches!(c.fg, Ink::Rgb(..))
                || !matches!(c.bg, Ink::Rgb(..))
                || c.modifier.intersects(Modifier::REVERSED | Modifier::DIM)
        }) {
            normalized = grid.clone();
            let text = grid
                .content
                .iter()
                .find_map(|c| (c.symbol() != " " && matches!(c.fg, Ink::Rgb(..))).then_some(c.fg))
                .unwrap_or(Ink::Rgb(230, 230, 230));
            for c in &mut normalized.content {
                c.fg = normalize(c.fg, text);
                c.bg = normalize(c.bg, base);
                if c.modifier.contains(Modifier::REVERSED) {
                    std::mem::swap(&mut c.fg, &mut c.bg);
                }
                if c.modifier.contains(Modifier::DIM)
                    && let (Ink::Rgb(r, g, b), Ink::Rgb(x, y, z)) = (c.fg, c.bg)
                {
                    c.fg = Ink::Rgb(r.midpoint(x), g.midpoint(y), b.midpoint(z));
                }
            }
            &normalized
        } else {
            grid
        };
        let fills = backgrounds(grid, scale, base);
        for (_, cell) in symbols(grid, scale) {
            let style = usize::from(cell.modifier.contains(Modifier::BOLD))
                + 2 * usize::from(cell.modifier.contains(Modifier::ITALIC));
            let cache = &mut self.symbols[style];
            if !cache.contains_key(cell.symbol()) {
                cache.insert(
                    cell.symbol().to_owned(),
                    shape(&mut self.fonts, face, cell.symbol(), style),
                );
            }
        }
        let (r, g, b) = match base {
            Ink::Rgb(r, g, b) => (r, g, b),
            _ => (2, 8, 3),
        };
        let area = TextArea {
            buffer: &self.empty,
            left: 0.,
            top: 0.,
            scale: 1.,
            bounds: TextBounds::default(),
            default_color: Color::rgb(92, 255, 138),
            custom_glyphs: &fills,
        };
        let mut pictures: Vec<_> = frame
            .images
            .iter()
            .map(|p| self.pictures.place(p, scale))
            .collect();
        // Draw before cell backgrounds: selection and dialog fills cover only
        // the overlapping part of the picture, followed by the text itself.
        loop {
            let images = pictures.iter().map(|(glyph, bounds)| TextArea {
                bounds: *bounds,
                custom_glyphs: std::slice::from_ref(glyph),
                ..area.clone()
            });
            let text = symbols(grid, scale).map(|(bounds, cell)| {
                let style = usize::from(cell.modifier.contains(Modifier::BOLD))
                    + 2 * usize::from(cell.modifier.contains(Modifier::ITALIC));
                TextArea {
                    buffer: &self.symbols[style][cell.symbol()],
                    left: bounds.left as f32,
                    top: bounds.top as f32,
                    scale,
                    bounds,
                    default_color: foreground(cell.fg),
                    custom_glyphs: &[],
                }
            });
            if let Err(e) = self.renderer.prepare_with_custom(
                cx.device,
                cx.queue,
                &mut self.fonts,
                &mut self.atlas,
                &self.viewport,
                images.chain(std::iter::once(area.clone())).chain(text),
                &mut self.cache,
                |req| Some(self.pictures.rasterize(req.id, req.width, req.height)),
            ) {
                self.atlas.trim();
                if !pictures.is_empty() {
                    // An image that cannot fit this device's atlas must not
                    // prevent the prompt and the rest of the grid from drawing.
                    pictures.clear();
                    continue;
                }
                eprintln!("Could not prepare grid: {e}");
                return;
            }
            break;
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
                            r: f64::from(r) / 255.,
                            g: f64::from(g) / 255.,
                            b: f64::from(b) / 255.,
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
#[path = "../../icons/capture.rs"]
mod capture;

#[cfg(test)]
mod tests;
