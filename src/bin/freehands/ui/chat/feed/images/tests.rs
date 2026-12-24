use super::*;
use crate::ui::{chat::feed::Scroll, shared::theme::Theme};
use ratatui::{backend::TestBackend, widgets::Block};
use ratatui_image::picker::{Picker, ProtocolType};
use std::time::Duration;

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="120"><rect width="120" height="60" fill="#ff0000"/><rect y="60" width="120" height="60" fill="#0000ff"/></svg>"##;

fn feed(root: &Path, protocol: ProtocolType) -> Feed {
    let mut picker = Picker::halfblocks();
    picker.set_protocol_type(protocol);
    let mut feed = Feed::default();
    feed.configure_images(Some(ImageTarget::Console(picker)), root, true);
    feed
}

fn draw(feed: &mut Feed, w: u16, h: u16) -> Buffer {
    let p = Theme::Slate.palette();
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("test terminal");
    let mut frame = term.get_frame();
    let area = frame.area();
    frame.render_widget(Block::new().bg(p.base).fg(p.text), area);
    feed.draw(&mut frame, area, p);
    assert!(
        frame
            .buffer_mut()
            .content
            .iter()
            .all(|c| !c.symbol().contains('\x1b')),
        "selection must see text only"
    );
    feed.paint_images(&mut frame, p, &mut Graphics::default());
    frame.buffer_mut().clone()
}

async fn load(feed: &mut Feed) {
    tokio::time::timeout(Duration::from_secs(5), feed.content_loaded())
        .await
        .expect("visible preview completed");
}

#[tokio::test]
async fn streamed_svg_clips_resizes_and_preserves_markdown() {
    let mut feed = feed(Path::new("."), ProtocolType::Halfblocks);
    let text = format!("```svg\n{SVG}\n```\n");
    for chunk in text.split_inclusive('`') {
        feed.delta(chunk);
    }
    feed.end_response();
    draw(&mut feed, 22, 5);
    load(&mut feed).await;
    let bottom = draw(&mut feed, 22, 5);
    assert_eq!(bottom[(6, 4)].bg, Color::Rgb(0, 0, 255));
    feed.scroll(Scroll::First);
    let top = draw(&mut feed, 22, 5);
    assert_eq!(top[(6, 1)].bg, Color::Rgb(255, 0, 0));
    assert!(feed.images.job.is_none());
    draw(&mut feed, 16, 12);
    load(&mut feed).await;
    let resized = draw(&mut feed, 16, 12);
    assert_eq!(resized[(6, 6)].bg, Color::Rgb(0, 0, 255));
    assert_eq!(resized[(6, 7)].bg, Theme::Slate.palette().base);
    feed.select(-1);
    assert_eq!(feed.selected(), Some(text.as_str()));
}

#[tokio::test]
async fn local_png_is_lazy_searchable_and_emits_sixel() {
    let dir = tempfile::tempdir().expect("workspace");
    image::RgbImage::from_pixel(100, 80, image::Rgb([20, 100, 255]))
        .save(dir.path().join("chart.png"))
        .expect("write PNG");
    let mut feed = feed(dir.path(), ProtocolType::Sixel);
    feed.markdown("![**Trend**](./chart.png)");
    feed.markdown(&"Other\n\n".repeat(16));
    draw(&mut feed, 42, 10);
    assert!(feed.images.job.is_none());
    feed.toggle_search();
    feed.search
        .as_mut()
        .expect("search")
        .editor
        .insert_str("trend");
    draw(&mut feed, 42, 10);
    load(&mut feed).await;
    let buf = draw(&mut feed, 42, 10);
    let text: String = buf.content.iter().map(|c| c.symbol()).collect();
    assert!(text.contains("[img] Trend"));
    assert!(text.contains("\x1bP") && text.contains("\x1b\\"));
    feed.toggle_search();
    draw(&mut feed, 42, 10);
    assert!(feed.images.cache.is_empty());
}

#[test]
fn never_preview_remote_escaping_literal_or_untrusted_content() {
    let mut feed = feed(Path::new("."), ProtocolType::Sixel);
    for url in [
        "https://example.org/x.png",
        "../x.svg",
        "/tmp/x.png",
        "C:/file.jpg",
        "//host/x.webp",
        "file:///x.png",
        "invalid.txt",
    ] {
        feed.markdown(&format!("![demo]({url})"));
    }
    feed.markdown("```markdown\n![example](file.png)\n```");
    feed.markdown(&format!("```svg\n{SVG}"));
    feed.image_workspace(Path::new("."), false);
    feed.markdown("![local](file.png)");
    feed.markdown(&format!("```svg\n{SVG}\n```"));
    assert!(
        !feed
            .lines
            .iter()
            .any(|row| matches!(row.kind, Kind::Image(_)))
    );
}

#[tokio::test]
async fn invalid_svg_returns_to_source() {
    let mut feed = feed(Path::new("."), ProtocolType::Halfblocks);
    feed.markdown("~~~svg\n<not-an-svg>\n~~~");
    draw(&mut feed, 40, 10);
    load(&mut feed).await;
    let buf = draw(&mut feed, 40, 10);
    let text: String = buf.content.iter().map(|c| c.symbol()).collect();
    assert!(text.contains("<not-an-svg>"));
    assert!(feed.images.job.is_none());
}

#[tokio::test]
async fn clipped_iterm_image_stays_inside_the_feed() {
    let mut feed = feed(Path::new("."), ProtocolType::Iterm2);
    feed.markdown(&format!("```svg\n{SVG}\n```"));
    draw(&mut feed, 24, 4);
    load(&mut feed).await;
    feed.scroll(Scroll::Lines(-2));
    let mut term = Terminal::new(TestBackend::new(24, 8)).expect("test terminal");
    let mut f = term.get_frame();
    let p = Theme::Slate.palette();
    f.render_widget(Block::new().bg(p.base).fg(p.text), f.area());
    feed.draw(&mut f, Rect::new(0, 0, 24, 4), p);
    f.render_widget("composer", Rect::new(4, 4, 12, 1));
    feed.paint_images(&mut f, p, &mut Graphics::default());
    assert!(f.buffer_mut()[(4, 0)].symbol().contains("1337;File"));
    assert_eq!(f.buffer_mut()[(4, 4)].symbol(), "c");
}

#[cfg(feature = "gui")]
#[tokio::test]
async fn native_svg_rescales_without_cell_resize_and_scrolls_behind_dialog() {
    use freehands_gui::GridSize;
    let mut grid = GridSize {
        cells: (24, 8),
        max_texture_dimension_2d: 2048,
        scale: 1.25,
    };
    let mut feed = Feed::default();
    feed.configure_images(Some(ImageTarget::Native(grid)), Path::new("."), true);
    feed.markdown(&format!("```svg\n{SVG}\n```"));
    let render = |feed: &mut Feed| {
        let mut term = Terminal::new(TestBackend::new(24, 8)).expect("test terminal");
        let mut frame = term.get_frame();
        let p = Theme::Slate.palette();
        frame.render_widget(Block::new().bg(p.base).fg(p.text), frame.area());
        feed.draw(&mut frame, Rect::new(0, 0, 24, 4), p);
        frame.render_widget("Dialog".bg(p.panel), Rect::new(7, 2, 6, 1));
        frame.render_widget("composer", Rect::new(4, 4, 12, 1));
        let mut graphics = Graphics::default();
        feed.paint_images(&mut frame, p, &mut graphics);
        assert_eq!(frame.buffer_mut()[(7, 2)].bg, p.panel);
        assert_eq!(frame.buffer_mut()[(4, 4)].symbol(), "c");
        assert!(
            frame
                .buffer_mut()
                .content
                .iter()
                .all(|c| !c.symbol().contains('\x1b'))
        );
        graphics.images
    };
    assert!(render(&mut feed).is_empty());
    load(&mut feed).await;
    let bottom = render(&mut feed);
    assert_eq!(bottom.len(), 1);
    assert_eq!(bottom[0].area, Rect::new(4, 0, 20, 4));
    assert_eq!(bottom[0].bitmap.size(), Size::new(225, 225));
    assert_eq!(bottom[0].cut, 5);
    feed.scroll(Scroll::Lines(-2));
    let middle = render(&mut feed);
    assert_eq!(middle[0].cut, 3);
    assert_eq!(middle[0].area.bottom(), 4);
    assert!(feed.images.job.is_none());
    grid.scale = 1.5;
    feed.image_size(grid);
    assert!(render(&mut feed).is_empty());
    load(&mut feed).await;
    assert_eq!(render(&mut feed)[0].bitmap.size(), Size::new(270, 270));
    assert_eq!(bottom[0].bitmap.size(), Size::new(225, 225));
}

#[cfg(feature = "gui")]
#[tokio::test]
async fn native_png_retains_intrinsic_pixels_until_it_needs_to_shrink() {
    let dir = tempfile::tempdir().expect("workspace");
    image::RgbImage::from_pixel(144, 72, image::Rgb([20, 100, 255]))
        .save(dir.path().join("chart.png"))
        .expect("write PNG");
    let mut feed = Feed::default();
    let grid = freehands_gui::GridSize {
        cells: (24, 8),
        max_texture_dimension_2d: 2048,
        scale: 1.,
    };
    feed.configure_images(Some(ImageTarget::Native(grid)), dir.path(), true);
    feed.markdown("![Example](chart.png)");
    for (width, expected) in [(24, Size::new(144, 72)), (12, Size::new(72, 36))] {
        draw(&mut feed, width, 8);
        load(&mut feed).await;
        draw(&mut feed, width, 8);
        let Some(Prepared {
            kind: PreparedKind::Native(bitmap, cells),
            ..
        }) = feed.images.cache.values().next()
        else {
            panic!("missing preview");
        };
        assert_eq!(bitmap.size(), expected);
        assert_eq!(cells.height, grid.rows(expected.height));
        assert_eq!(cells.width, grid.columns(expected.width));
        let at = |x, y| feed.link_at(Position::new(x, y), Theme::Slate.palette());
        assert_eq!(at(4, 1), Some("chart.png"));
        assert_eq!(at(4, 3), Some("chart.png"));
        assert_eq!(at(4 + cells.width, 3), None);
    }
}

#[test]
fn terminal_raster_does_not_expand_to_fill_spare_cells() {
    let dir = tempfile::tempdir().expect("workspace");
    image::RgbImage::from_pixel(13, 11, image::Rgb([12, 34, 56]))
        .save(dir.path().join("small.png"))
        .expect("save PNG");
    let source = Source::file(&Arc::from(dir.path()), "small.png").expect("local image");
    let mut picker = Picker::halfblocks(); // 10 × 20 pixel cells
    let bounds = Size::new(60, 20);
    let pixels = source
        .terminal_image(&picker, bounds)
        .expect("PNG")
        .into_rgba8();
    assert_eq!(pixels.dimensions(), (20, 20));
    assert_eq!(pixels.get_pixel(12, 10).0, [12, 34, 56, 255]);
    assert_eq!(pixels.get_pixel(13, 10).0[3], 0);
    assert_eq!(pixels.get_pixel(12, 11).0[3], 0);
    for protocol in [
        ProtocolType::Iterm2,
        ProtocolType::Sixel,
        ProtocolType::Kitty,
        ProtocolType::Halfblocks,
    ] {
        picker.set_protocol_type(protocol);
        let Some(Prepared {
            kind: PreparedKind::Console(image),
            ..
        }) = source.encode(&ImageTarget::Console(picker.clone()), bounds, None)
        else {
            panic!("missing preview");
        };
        assert_eq!(image.size(), Size::new(2, 1), "{protocol:?}");
    }
}

#[tokio::test]
async fn missing_file_keeps_caption_without_a_blank_row() {
    let dir = tempfile::tempdir().expect("workspace");
    let mut feed = feed(dir.path(), ProtocolType::Halfblocks);
    let mut plain = Feed::default();
    for target in [&mut feed, &mut plain] {
        target.markdown("![Trend](missing.png)");
        target.line("after");
    }
    draw(&mut feed, 32, 8);
    load(&mut feed).await;
    assert_eq!(draw(&mut feed, 32, 8), draw(&mut plain, 32, 8));
    assert!(feed.images.job.is_none());
}

#[tokio::test]
async fn kitty_survives_modal_and_releases_data_on_scroll() {
    let mut feed = feed(Path::new("."), ProtocolType::Kitty);
    feed.markdown(&format!("```svg\n{SVG}\n```"));
    draw(&mut feed, 24, 8);
    load(&mut feed).await;
    let mut terminal = Terminal::new(TestBackend::new(24, 8)).expect("test terminal");
    let mut console = crate::ui::host::ConsoleImages::default();
    let mut output = Vec::new();
    let mut paint = |feed: &mut Feed, modal: bool| {
        let mut graphics = Graphics::default();
        let p = Theme::Slate.palette();
        let frame = terminal
            .draw(|f| {
                f.render_widget(Block::new().bg(p.base), f.area());
                if !modal {
                    feed.draw(f, f.area(), p);
                }
                feed.paint_images(f, p, &mut graphics);
            })
            .expect("frame");
        if let Some(ids) = graphics.kitty {
            console.retain(ids, &mut output).expect("Kitty cleanup");
        }
        frame
            .buffer
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
    };
    let upload = paint(&mut feed, false);
    let id: u32 = upload
        .split_once("\x1b_Gq=2,i=")
        .expect("upload")
        .1
        .split_once(',')
        .expect("Kitty ID field")
        .0
        .parse()
        .expect("image ID");
    assert!(!paint(&mut feed, true).contains('\u{10eeee}'));
    let restored = paint(&mut feed, false);
    assert!(restored.contains('\u{10eeee}') && !restored.contains("\x1b_G"));
    assert!(feed.images.job.is_none());
    feed.markdown(&"Other\n\n".repeat(16));
    paint(&mut feed, false);
    assert_eq!(output, format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").as_bytes());
}

#[tokio::test]
async fn sixel_skips_unchanged_frames_but_repaints_after_occlusion_and_scroll() {
    let mut feed = feed(Path::new("."), ProtocolType::Sixel);
    feed.markdown(&format!("```svg\n{SVG}\n```"));
    draw(&mut feed, 24, 5);
    load(&mut feed).await;
    let mut terminal = Terminal::new(TestBackend::new(24, 5)).expect("test terminal");
    let p = Theme::Slate.palette();
    let mut paint = |feed: &mut Feed, covered: bool| {
        let frame = terminal
            .draw(|f| {
                f.render_widget(Block::new().bg(p.base), f.area());
                feed.draw(f, f.area(), p);
                if covered {
                    f.render_widget("dialog", Rect::new(5, 1, 6, 1));
                }
                feed.paint_images(f, p, &mut Graphics::default());
            })
            .expect("frame");
        frame.buffer[(4, 0)].clone()
    };
    assert!(paint(&mut feed, false).symbol().contains("\x1bP"));
    let repeated = paint(&mut feed, false);
    assert_eq!(repeated.diff_option, ratatui::buffer::CellDiffOption::Skip);
    assert_eq!(repeated.symbol(), " ");
    assert_eq!(paint(&mut feed, true).symbol(), " ");
    assert!(paint(&mut feed, false).symbol().contains("\x1bP"));
    feed.scroll(Scroll::Lines(-1));
    assert!(paint(&mut feed, false).symbol().contains("\x1bP"));
}

#[tokio::test]
async fn markdown_images_inside_lists_preview_inline() {
    let dir = tempfile::tempdir().expect("workspace");
    image::RgbImage::from_pixel(40, 20, image::Rgb([10, 200, 90]))
        .save(dir.path().join("plot.png"))
        .expect("write PNG");
    let mut feed = feed(dir.path(), ProtocolType::Halfblocks);
    feed.markdown("- ![Plot](plot.png)");
    draw(&mut feed, 40, 10);
    load(&mut feed).await;
    assert!(
        feed.lines
            .iter()
            .any(|row| matches!(&row.kind, Kind::Image(img) if img.height > 0))
    );
}
