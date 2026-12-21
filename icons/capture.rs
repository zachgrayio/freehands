//! Offscreen terminal capture for render.py. No window or GPU required.
use super::*;
#[path = "mark.rs"]
mod mark;

#[test]
#[ignore = "asset generation: run icons/render.py"]
fn capture_banner() {
    let scale = 12.;
    let width = x(mark::SUNSET.len(), scale) as usize;
    let height = y(mark::FH.len(), scale) as usize;
    let mut pixels = vec![0u8; width * height * 3];
    let mut coverage = vec![0u8; width * height];
    let mut fonts = fonts();
    let mut cache = SwashCache::new();
    let mut grid = Grid::empty(ratatui::layout::Rect::new(
        0,
        0,
        mark::SUNSET.len() as u16,
        mark::FH.len() as u16,
    ));
    for (row, line) in mark::FH.iter().enumerate() {
        for (col, (ch, ink)) in line.chars().zip(mark::SUNSET).enumerate() {
            grid[(col as u16, row as u16)]
                .set_char(ch)
                .set_fg(Ink::from_u32(ink));
        }
    }
    for (bounds, cell) in symbols(&grid, scale) {
        let text = shape(&mut fonts, Face::JetBrains, cell.symbol(), 0);
        let run = text.layout_runs().next().expect("layout run");
        let glyph = &run.glyphs[0];
        assert_ne!(glyph.glyph_id, 0, "missing {}", cell.symbol());
        if cell.symbol() == "⣼" && bounds.top == 0 {
            println!(
                "Braille font: {}",
                fonts
                    .db()
                    .face(glyph.font_id)
                    .expect("glyph face")
                    .post_script_name
            );
        }
        // Same physical placement, baseline and mask as Glyphon's TextArea.
        let g = glyph.physical((bounds.left as f32, bounds.top as f32), scale);
        let baseline = g.y + (run.line_y * scale).round() as i32;
        cache.with_pixels(
            &mut fonts,
            g.cache_key,
            foreground(cell.fg),
            |dx, dy, color| {
                let (x, y) = (g.x + dx, baseline + dy);
                if (bounds.left..bounds.right).contains(&x)
                    && (bounds.top..bounds.bottom).contains(&y)
                {
                    let i = (y as usize * width + x as usize) * 3;
                    coverage[i / 3] = color.a();
                    for (dst, src) in
                        pixels[i..i + 3]
                            .iter_mut()
                            .zip([color.r(), color.g(), color.b()])
                    {
                        *dst = (u16::from(src) * u16::from(color.a()) / 255) as u8;
                    }
                }
            },
        );
    }
    let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
    ppm.extend(pixels);
    let path = std::path::PathBuf::from(
        std::env::var_os("FREEHANDS_CAPTURE").expect("capture destination"),
    );
    std::fs::write(&path, ppm).expect("write captured icon");
    std::fs::write(path.with_extension("alpha"), coverage).expect("write alpha mask");
}
