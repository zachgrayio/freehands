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
    feed.markdown("![**Trend**](chart.png)");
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
        scale: 1.,
    };
    feed.configure_images(Some(ImageTarget::Native(grid)), dir.path(), true);
    feed.markdown("![Example](chart.png)");
    for (width, expected) in [(24, Size::new(144, 72)), (12, Size::new(72, 36))] {
        draw(&mut feed, width, 8);
        load(&mut feed).await;
        let Some(Prepared::Native(bitmap, rows)) = feed.images.cache.values().next() else {
            panic!("missing preview");
        };
        assert_eq!(bitmap.size(), expected);
        assert_eq!(*rows, grid.rows(expected.height));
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
        let Some(Prepared::Console(image)) =
            source.encode(&ImageTarget::Console(picker.clone()), bounds)
        else {
            panic!("missing preview");
        };
        assert_eq!(image.size(), Size::new(2, 1), "{protocol:?}");
    }
}
