//! A Ratatui frame rendered on ZGUI's device. No window, adapter or queue of our own.
use glyphon::{
    Attrs, Buffer, Cache, Color, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache,
    TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use glyphon::{ColorMode, ContentType, CustomGlyph, RasterizedCustomGlyph};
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
    empty: Buffer,
    symbols: [HashMap<String, Buffer>; 2],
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
    for (line, row) in grid.content.chunks(grid.area.width as usize).enumerate() {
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
        let ink =
            |c: &ratatui::buffer::Cell| c.modifier.contains(Modifier::UNDERLINED).then_some(c.fg);
        let mut start = 0;
        for cells in row.chunk_by(|a, b| ink(a) == ink(b)) {
            let end = start + cells.len();
            if let Some(color) = ink(&cells[0]) {
                fills.push(CustomGlyph {
                    left: x(start),
                    top: y(line + 1) - (3. * scale).round(),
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
    fills
}

// A font's advance is not a terminal cell width. Shape each distinct cell once
// and place it by column, so fallback fonts and bold runs cannot move borders.
fn symbols(grid: &Grid, scale: f32) -> impl Iterator<Item = (TextBounds, &ratatui::buffer::Cell)> {
    grid.content
        .chunks(grid.area.width as usize)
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

fn foreground(ink: Ink) -> Color {
    match ink {
        Ink::Rgb(r, g, b) => Color::rgb(r, g, b),
        _ => Color::rgb(92, 255, 138),
    }
}

fn shape(fonts: &mut FontSystem, face: Face, symbol: &str, bold: bool) -> Buffer {
    let mut text = Buffer::new_empty(Metrics::new(f32::from(BASE_FONT), LINE));
    text.set_wrap(Wrap::None);
    let mut attrs = Attrs::new().family(match face {
        Face::System => Family::Monospace,
        _ => Family::Name(face.label()),
    });
    if bold {
        attrs = attrs.weight(Weight::BOLD);
    }
    text.set_text(symbol, &attrs, Shaping::Advanced, None);
    text.shape_until_scroll(fonts, false);
    text
}

impl Painter {
    pub fn new(cx: &SurfaceRenderCx<'_>) -> Self {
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
        Self {
            device: device.clone(),
            fonts: fonts(),
            face: Face::JetBrains,
            cache: SwashCache::new(),
            viewport,
            atlas,
            renderer,
            empty: Buffer::new_empty(Metrics::new(f32::from(BASE_FONT), LINE)),
            symbols: Default::default(),
        }
    }

    pub fn draw(&mut self, cx: &SurfaceRenderCx<'_>, grid: &Grid, face: Face, scale: f32) {
        if self.device != *cx.device {
            *self = Self::new(cx);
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
        let base = grid.content.first().map_or(Ink::Reset, |cell| cell.bg);
        let fills = backgrounds(grid, scale, base);
        for (_, cell) in symbols(grid, scale) {
            let bold = cell.modifier.contains(Modifier::BOLD);
            let cache = &mut self.symbols[bold as usize];
            if !cache.contains_key(cell.symbol()) {
                cache.insert(
                    cell.symbol().to_owned(),
                    shape(&mut self.fonts, face, cell.symbol(), bold),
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
        let text = symbols(grid, scale).map(|(bounds, cell)| {
            let bold = cell.modifier.contains(Modifier::BOLD);
            TextArea {
                buffer: &self.symbols[bold as usize][cell.symbol()],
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
            std::iter::once(area).chain(text),
            &mut self.cache,
            |req| {
                Some(RasterizedCustomGlyph {
                    data: vec![255; usize::from(req.width) * usize::from(req.height)],
                    content_type: ContentType::Mask,
                })
            },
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
mod tests {
    use super::*;
    #[test]
    fn bundled_fonts_resolve_regular_and_bold() {
        let mut fonts = fonts();
        for face in [Face::JetBrains, Face::Plex] {
            for bold in [false, true] {
                let text = shape(&mut fonts, face, "A", bold);
                let id = text.layout_runs().next().unwrap().glyphs[0].font_id;
                let actual = fonts.db().face(id).unwrap();
                assert_eq!(actual.families[0].0, face.label());
                assert_eq!(
                    actual.weight,
                    if bold { Weight::BOLD } else { Weight::NORMAL }
                );
            }
        }
    }

    #[test]
    fn terminal_zoom_shortcuts_are_bounded_and_reversible() {
        let base = Zoom::default();
        assert_eq!(base.factor(), 1.);
        assert_eq!(base.shortcut("+"), base.shortcut("="));
        let larger = base.shortcut("+").unwrap();
        assert!(larger.factor() > 1.);
        assert_eq!(larger.shortcut("/"), Some(base));
        assert_eq!(larger.shortcut("-"), Some(base));
        assert_eq!(larger.shortcut("0"), Some(base));
        assert_eq!(base.shortcut("v"), None);
        for (key, limit) in [("+", 36), ("-", 8)] {
            let mut size = base;
            for _ in 0..80 {
                size = size.shortcut(key).unwrap();
            }
            assert_eq!(size, Zoom(limit));
        }
    }
    #[test]
    fn pointer_tracks_zoomed_glyph_boundaries() {
        for zoom in [Zoom(8), Zoom(15), Zoom(19), Zoom(36)] {
            for dpi in [1., 1.25, 1.5, 2.] {
                let scale = dpi * zoom.factor();
                for i in 1..100 {
                    let (px, py) = (x(i, scale), y(i, scale));
                    let n = i as u16;
                    assert_eq!(zoom.hit(px, py, dpi), (n, n));
                    assert_eq!(zoom.hit(px - 1., py - 1., dpi), (n - 1, n - 1));
                }
            }
        }
    }
    #[test]
    fn underlined_actions_keep_their_ink_and_span_at_fractional_dpi() {
        let mut grid = Grid::empty(ratatui::layout::Rect::new(0, 0, 12, 1));
        let style = ratatui::style::Style::default()
            .fg(Ink::Rgb(30, 200, 70))
            .underlined();
        grid.set_string(1, 0, "Undo all", style);
        grid.set_string(9, 0, "!", style.fg(Ink::Rgb(220, 20, 10)));
        for scale in [0.6, 1., 1.25, 2.] {
            let fills = backgrounds(&grid, scale, Ink::Reset);
            assert_eq!(fills.len(), 2);
            assert_eq!(fills[0].color, Some(Color::rgb(30, 200, 70)));
            assert_eq!(fills[0].left, x(1, scale));
            assert_eq!(fills[0].left + fills[0].width, x(9, scale));
            assert!(fills[0].height >= 1. && fills[0].top + fills[0].height <= y(1, scale));
        }
    }
    #[test]
    fn selection_is_one_pixel_aligned_run_at_fractional_dpi() {
        let mut grid = Grid::empty(ratatui::layout::Rect::new(0, 0, 6, 1));
        grid.set_string(
            1,
            0,
            "abc",
            ratatui::style::Style::default().bg(Ink::Rgb(57, 255, 106)),
        );
        let fills = backgrounds(&grid, 1.25, Ink::Reset);
        assert_eq!(fills.len(), 1);
        assert_eq!((fills[0].left, fills[0].width), (11., 34.));
    }
    #[test]
    fn cursor_and_modal_align_after_long_mixed_rows() {
        use ratatui::style::Style;
        let mut grid = Grid::empty(ratatui::layout::Rect::new(0, 0, 300, 2));
        grid.set_string(0, 0, "a".repeat(257), Style::default());
        grid.set_string(0, 1, "界".repeat(100), Style::default().bold());
        let highlight = Style::default().bg(Ink::Rgb(57, 255, 106));
        grid.set_string(257, 0, "x", highlight);
        grid.set_string(257, 1, "│ Budget", highlight);
        for scale in [1., 1.25, 1.5, 2.] {
            let fills = backgrounds(&grid, scale, Ink::Reset);
            let positions: Vec<_> = symbols(&grid, scale)
                .filter(|(_, c)| matches!(c.symbol(), "x" | "│"))
                .map(|(b, _)| (b.left as f32, b.top as f32))
                .collect();
            assert_eq!(positions.len(), 2);
            assert_eq!(positions[0].0, (257. * CELL * scale).round());
            assert_eq!(positions[0].0, positions[1].0);
            assert_eq!(
                positions,
                fills.iter().map(|f| (f.left, f.top)).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn wide_cells_do_not_shift_the_next_column() {
        let mut grid = Grid::empty(ratatui::layout::Rect::new(0, 0, 4, 2));
        grid.set_string(0, 0, "界ab", ratatui::style::Style::default());
        grid.set_string(0, 1, "test", ratatui::style::Style::default().bold());
        let positions: Vec<_> = symbols(&grid, 1.)
            .map(|(b, c)| (b.left as f32, b.top as f32, c.symbol()))
            .collect();
        assert_eq!(
            &positions[..4],
            &[
                (0., 0., "界"),
                (18., 0., "a"),
                (27., 0., "b"),
                (0., 21., "t")
            ]
        );
    }
}
