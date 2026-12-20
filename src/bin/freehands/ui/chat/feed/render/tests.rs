use super::*;
use crate::ui::shared::theme::Theme;
use ratatui::backend::TestBackend;
use std::time::{Duration, Instant};

type Screen = Terminal<TestBackend>;

fn screen(width: u16, height: u16) -> Screen {
    Terminal::new(TestBackend::new(width, height)).unwrap()
}

fn paint(feed: &mut Feed, term: &mut Screen, theme: Theme) -> Duration {
    let p = theme.palette();
    let mut elapsed = Duration::ZERO;
    term.draw(|f| {
        let area = f.area();
        f.render_widget(Block::new().bg(p.base).fg(p.text), area);
        let start = Instant::now();
        feed.draw(f, area, p);
        elapsed = start.elapsed();
    })
    .unwrap();
    elapsed
}

#[test]
fn resize_and_scrolling_measure_only_the_window() {
    let mut feed = Feed::default();
    for _ in 0..20_000 {
        feed.push(Kind::Body, "short");
    }
    for width in [120, 48, 83] {
        let mut term = screen(width, 20);
        feed.viewport.measured = 0;
        paint(&mut feed, &mut term, Theme::Slate);
        assert_eq!(feed.viewport.measured, 20);
        let hits = feed.viewport.cache.hits;
        paint(&mut feed, &mut term, Theme::Slate);
        assert_eq!(feed.viewport.cache.hits - hits, 20);
        assert_eq!(feed.viewport.measured, 20);
    }
    let mut term = screen(83, 20);
    feed.scroll(Scroll::Lines(-1));
    paint(&mut feed, &mut term, Theme::Slate);
    assert_eq!(feed.viewport.measured, 21);
    let hits = feed.viewport.cache.hits;
    feed.scroll(Scroll::PageUp);
    paint(&mut feed, &mut term, Theme::Slate);
    assert_eq!(feed.viewport.cache.hits, hits);
    assert_eq!(feed.viewport.measured, 40);
    // Bypassing cache admission on a jump keeps the old viewport hot.
    feed.scroll(Scroll::PageDown);
    paint(&mut feed, &mut term, Theme::Slate);
    paint(&mut feed, &mut term, Theme::Slate);
    assert_eq!(feed.viewport.cache.hits - hits, 20);
    feed.scroll(Scroll::First);
    paint(&mut feed, &mut term, Theme::Slate);
    assert_eq!(feed.viewport.measured, 60);
    feed.line("unseen output");
    paint(&mut feed, &mut term, Theme::Slate);
    assert_eq!(feed.viewport.measured, 60);
}

#[test]
fn cached_cells_and_clipping_match_eager_rendering() {
    let mut feed = Feed::default();
    for i in 1..=50 {
        feed.user(&format!("{i} 入力 🥑 e\u{301}"));
        feed.markdown(&format!(
            "**message {i}**: {}",
            "some `Rust` code ".repeat(i % 8 + 1)
        ));
    }
    for (width, height, theme) in [
        (76, 20, Theme::Slate),
        (76, 20, Theme::Paper),
        (23, 14, Theme::Grove),
    ] {
        let p = theme.palette();
        let mut term = screen(width, height);
        let mut reference = screen(width, height);
        let mut rows = Vec::new();
        for (index, row) in feed.lines.iter().enumerate() {
            let (prefix, body) = row.view(p, width);
            for cut in 0..body.line_count(width - prefix.width() as u16).max(1) {
                rows.push((index, cut));
            }
        }
        feed.scroll(Scroll::Latest);
        let bottom = rows.len() - usize::from(height);
        let mut top = bottom;
        for shift in [0, 0, -1, -2, -9, -17, 0, 1, 1, -10000, 2, 10, 1, 10000, 0] {
            feed.scroll(Scroll::Lines(shift));
            top = top.saturating_add_signed(shift).min(bottom);
            paint(&mut feed, &mut term, theme);
            reference
                .draw(|f| {
                    let area = f.area();
                    f.render_widget(Block::new().bg(p.base).fg(p.text), area);
                    for (rect, &(index, cut)) in area.rows().zip(&rows[top..]) {
                        feed.lines[index].paint(f, rect, cut, p);
                    }
                })
                .unwrap();
            assert_eq!(
                term.backend().buffer(),
                reference.backend().buffer(),
                "{width}x{height}, top {top}"
            );
        }
    }
}

#[test]
fn clipped_fold_anchor_survives_height_changes() {
    let mut feed = Feed::default();
    for i in 0..130 {
        feed.line(format!("row {i}"));
    }
    feed.tool("Output", "echo one");
    let mut short = screen(80, 18);
    let mut tall = screen(80, 25);
    paint(&mut feed, &mut short, Theme::Slate);
    paint(&mut feed, &mut tall, Theme::Slate);
    feed.tool_result("Done", "one\ntwo\nthree\nfour\nfive");
    feed.click(Position::new(3, 23));
    paint(&mut feed, &mut short, Theme::Slate);
    let before = short
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(before.contains("▸ Output (5 lines)") && !before.contains("three"));
    feed.click(Position::new(3, 17));
    paint(&mut feed, &mut short, Theme::Slate);
    assert!(
        short
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
            .contains("five")
    );
}

#[test]
#[ignore = "release-only viewport timing benchmark"]
fn viewport_speed() {
    for pages in [10, 100, 1000, 10_000] {
        let mut feed = Feed::default();
        for i in 0..pages * 20 {
            feed.push(Kind::Rail,Line::from(vec![
                format!("{i:08} ").dark_gray(), "render ".bold(), "cached viewport ".cyan(),
                "with unicode 日本語 and normal punctuation. ".into(),
                "Example of a long styled line that wraps to the next row without truncating any text or repeating its prefix.".into(),
            ]));
        }
        let mut term = screen(120, 40);
        let draw = |feed: &mut Feed, term: &mut Screen| paint(feed, term, Theme::Slate);
        let first = draw(&mut feed, &mut term);
        assert_eq!(feed.viewport.measured, 20);
        println!("{pages} pages; first layout + paint: {first:?}");
        let mut narrow = screen(92, 40);
        for op in ["static", "scroll", "page", "resize"] {
            feed.scroll(Scroll::Latest);
            draw(&mut feed, &mut term);
            draw(&mut feed, &mut term);
            let mut times = Vec::with_capacity(160);
            for i in 0..160 {
                match op {
                    "scroll" => feed.scroll(Scroll::Lines(-1)),
                    "page" => feed.scroll(if i % 16 < 8 {
                        Scroll::PageUp
                    } else {
                        Scroll::PageDown
                    }),
                    _ => (),
                }
                let screen = if op == "resize" && i % 2 == 0 {
                    &mut narrow
                } else {
                    &mut term
                };
                times.push(draw(&mut feed, screen));
            }
            times.sort_unstable();
            println!("{op} median {:?}, p95 {:?}", times[80], times[151]);
        }
    }
}
