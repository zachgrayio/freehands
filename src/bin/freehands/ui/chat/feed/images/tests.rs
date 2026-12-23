use super::*;
use crate::ui::{chat::feed::Scroll, shared::theme::Theme};
use ratatui::{backend::TestBackend, widgets::Block};
use ratatui_image::picker::ProtocolType;
use std::time::Duration;

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="120"><rect width="120" height="60" fill="#ff0000"/><rect y="60" width="120" height="60" fill="#0000ff"/></svg>"##;

fn feed(root: &Path, protocol: ProtocolType) -> Feed {
    let mut picker = Picker::halfblocks();
    picker.set_protocol_type(protocol);
    let mut feed = Feed::default();
    feed.configure_images(Some(picker), root, true);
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
    feed.paint_images(&mut frame, p);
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
    feed.paint_images(&mut f, p);
    assert!(f.buffer_mut()[(4, 0)].symbol().contains("1337;File"));
    assert_eq!(f.buffer_mut()[(4, 4)].symbol(), "c");
}
