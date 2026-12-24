use super::*;
#[test]
fn only_reset_inherits_theme() {
    let color = |c| normalize(c, Ink::Rgb(1, 2, 3));
    assert_eq!(color(Ink::Reset), Ink::Rgb(1, 2, 3));
    assert_eq!(color(Ink::LightBlue), Ink::Rgb(92, 92, 255));
    assert_eq!(color(Ink::Indexed(12)), color(Ink::LightBlue));
    assert_eq!(color(Ink::Indexed(196)), Ink::Rgb(255, 0, 0));
    assert_eq!(color(Ink::Indexed(255)), Ink::Rgb(238, 238, 238));
}
#[test]
fn bundled_fonts_resolve_regular_and_bold() {
    let mut fonts = fonts();
    for face in [Face::JetBrains, Face::Plex] {
        for bold in [false, true] {
            let text = shape(&mut fonts, face, "A", usize::from(bold));
            let id = text.layout_runs().next().expect("text layout").glyphs[0].font_id;
            let actual = fonts.db().face(id).expect("bundled font");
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
    let larger = base.shortcut("+").expect("zoom in");
    assert!(larger.factor() > 1.);
    assert_eq!(larger.shortcut("/"), Some(base));
    assert_eq!(larger.shortcut("-"), Some(base));
    assert_eq!(larger.shortcut("0"), Some(base));
    assert_eq!(base.shortcut("v"), None);
    for (key, limit) in [("+", 36), ("-", 8)] {
        let mut size = base;
        for _ in 0..80 {
            size = size.shortcut(key).expect("zoom shortcut");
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

#[test]
fn empty_grid_and_strikethrough_are_safe() {
    let empty = Grid::empty(ratatui::layout::Rect::new(0, 0, 0, 1));
    assert!(backgrounds(&empty, 1., Ink::Reset).is_empty());
    assert_eq!(symbols(&empty, 1.).count(), 0);
    let mut grid = Grid::empty(ratatui::layout::Rect::new(0, 0, 4, 1));
    grid.set_string(0, 0, "done", ratatui::style::Style::default().crossed_out());
    assert_eq!(backgrounds(&grid, 1., Ink::Reset).len(), 1);
}

#[test]
fn native_image_follows_absolute_edges_and_clips_both_ends() {
    use ratatui::layout::{Rect, Size};
    let grid = GridSize {
        cells: (120, 40),
        max_texture_dimension_2d: 2048,
        scale: 1.25,
    };
    let area = Rect::new(6, 1, 105, 5);
    assert_eq!(grid.image_bounds(area), Size::new(1181, 945));
    assert_eq!(grid.rows(372), 15);
    let wide = Rect::new(0, 0, 300, 10);
    assert_eq!(grid.image_bounds(wide).width, 2048);
    let large = GridSize {
        max_texture_dimension_2d: 8192,
        ..grid
    };
    assert_eq!(large.image_bounds(wide).width, 3072);
    let image = Placement {
        bitmap: Bitmap::new(Size::new(1181, 372), vec![0; 1181 * 372 * 4]).expect("RGBA"),
        area,
        cut: 6,
    };
    let mut pictures = images::Pictures::default();
    let (glyph, clip) = pictures.place(&image, grid.scale);
    assert!(glyph.snap_to_physical_pixel);
    assert_eq!(
        (glyph.left, glyph.top, glyph.width, glyph.height),
        (68., -131., 1181., 372.)
    );
    assert_eq!(
        (clip.left, clip.right, clip.top, clip.bottom),
        (68, 1249, 26, 158)
    );
}

#[test]
fn atlas_reuses_scroll_pixels_but_never_aliases_sessions() {
    use ratatui::layout::{Rect, Size};
    let preview = |color| Placement {
        bitmap: Bitmap::new(Size::new(1, 1), vec![color; 4]).expect("RGBA"),
        area: Rect::new(0, 0, 1, 1),
        cut: 0,
    };
    let mut pictures = images::Pictures::default();
    let mut first = preview(24);
    let id = pictures.place(&first, 1.).0.id;
    assert_ne!(id, 0);
    first.area.y = 3;
    assert_eq!(id, pictures.place(&first, 1.).0.id);
    let second = preview(128);
    let next = pictures.place(&second, 1.).0.id;
    assert_ne!(id, next);
    assert_eq!(pictures.rasterize(id, 1, 1).data, [24; 4]);
    assert_eq!(pictures.rasterize(next, 1, 1).data, [128; 4]);
    drop(first);
    assert_eq!(pictures.rasterize(id, 1, 1).data, [0; 4]);
    assert_eq!(pictures.rasterize(0, 1, 1).data, [255]);
}

#[test]
fn viewer_title_bar_does_not_cover_body_images_with_opaque_fills() {
    use ratatui::layout::Rect;
    use ratatui::style::Style;
    let base = Ink::Rgb(15, 17, 26);
    let panel = Ink::Rgb(24, 28, 42);
    let mut buffer = Grid::empty(Rect::new(0, 0, 20, 6));
    buffer.set_style(buffer.area, Style::default().bg(base));
    buffer.set_style(Rect::new(0, 0, 20, 1), Style::default().bg(panel));
    let explicit = GridFrame {
        buffer: buffer.clone(),
        base: Some(base),
        ..Default::default()
    };
    let inferred = GridFrame {
        buffer,
        ..Default::default()
    };
    for frame in [explicit, inferred] {
        let detected = base_color(&frame);
        assert_eq!(detected, base);
        let fills = backgrounds(&frame.buffer, 1., detected);
        assert_eq!(fills.len(), 1, "only the top title bar should emit a fill");
        assert_eq!(fills[0].top, 0.);
        assert_eq!(fills[0].height, LINE);
    }
}
