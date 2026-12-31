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
                        feed.lines[index].paint(f, rect, cut, p, None, true);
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

fn contents(term: &Screen) -> String {
    term.backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn mermaid_stream_and_replay_show_diagram_and_copy_source() {
    let source =
        "**Before**\n\n```mermaid\nflowchart LR\n  A[Build] --> B[Deploy]\n```\n\nAfter `code`";
    for stream in [false, true] {
        let mut feed = Feed::default();
        if stream {
            feed.user("Draw it");
            feed.delta("\n");
            for chunk in source.split_inclusive('`') {
                feed.delta(chunk);
            }
            feed.end_response();
        } else {
            feed.markdown(source);
        }
        let mut wide = screen(80, 20);
        paint(&mut feed, &mut wide, Theme::Slate);
        let text = contents(&wide);
        assert!(
            text.contains("Before") && text.contains("After code"),
            "{text}"
        );
        assert!(
            !text.contains("**") && !text.contains("flowchart"),
            "{text}"
        );
        assert!(
            text.contains("Build") && text.contains("Deploy") && text.contains('┌'),
            "{text}"
        );
        let mut narrow = screen(16, 20);
        paint(&mut feed, &mut narrow, Theme::Paper);
        assert!(contents(&narrow).contains("flowchart"));
        paint(&mut feed, &mut wide, Theme::Paper);
        assert!(!contents(&wide).contains("flowchart"));
        feed.select(-1);
        assert_eq!(feed.selected(), Some(source));
    }
}

#[test]
fn mermaid_only_replaces_complete_top_level_fences() {
    let mut feed = Feed::default();
    feed.delta("````markdown\n```mermaid\ngraph LR; X-->Y\n```\n");
    assert!(feed.lines.is_empty());
    feed.delta("````\n");
    feed.delta("```mermaid\nunknownDiagram\n```\n");
    feed.delta("```mermaid\ngraph LR; A-->B\n");
    feed.end_response();
    let mut term = screen(80, 18);
    paint(&mut feed, &mut term, Theme::Slate);
    let text = contents(&term);
    assert!(
        text.contains("X-->Y") && text.contains("unknownDiagram") && text.contains("A-->B"),
        "{text}"
    );
    assert!(!text.contains('┌'), "{text}");
}

#[test]
fn mermaid_multiple_diagrams_preserve_links_and_searchable_labels() {
    let mut feed = Feed::default();
    feed.markdown("[Guide][docs]\n\n~~~Mermaid\nsequenceDiagram\nAlice->>Bob: Hello\n~~~\n\n```mermaid\ngraph TD; A[Start]-->B[Finish]\n```\n\n[docs]: /guide");
    feed.toggle_search();
    feed.search
        .as_mut()
        .expect("search open")
        .editor
        .insert_str("alice");
    let mut term = screen(100, 40);
    paint(&mut feed, &mut term, Theme::Slate);
    let text = contents(&term);
    assert!(
        text.contains("Guide (/guide)") && text.contains("Hello") && text.contains("Finish"),
        "{text}"
    );
    assert!(
        !text.contains("sequenceDiagram") && !text.contains("graph TD"),
        "{text}"
    );
}

#[test]
fn links_follow_wrapped_labels_scroll_and_theme_changes() {
    let mut feed = Feed::default();
    feed.markdown("[**界 Docs**](guide.md) and [Docs][site]\n\n[site]: https://example.org/a");
    let mut term = screen(80, 5);
    paint(&mut feed, &mut term, Theme::Slate);
    let at = |x, y| feed.link_at(Position::new(x, y), Theme::Slate.palette());
    assert_eq!(at(3, 1), None);
    assert_eq!(at(4, 1), Some("guide.md"));
    assert_eq!(at(5, 1), Some("guide.md"));
    assert_eq!(at(13, 1), Some("guide.md"));
    assert_eq!(at(24, 1), None);
    assert_eq!(at(28, 1), Some("https://example.org/a"));
    assert_eq!(
        term.backend().buffer()[(4, 1)].bg,
        Theme::Slate.palette().base
    );
    let mut term = screen(14, 1);
    paint(&mut feed, &mut term, Theme::Paper);
    assert_eq!(
        feed.link_at(Position::new(4, 0), Theme::Paper.palette()),
        Some("https://example.org/a")
    );
}

#[test]
fn bare_links_keep_queries_and_balanced_parentheses_not_punctuation() {
    let mut feed = Feed::default();
    feed.user("Go (https://example.org/a_(b)?x=2&y=3), now.");
    feed.markdown("See HTTP://localhost:8080/a.");
    feed.user("[Help](docs/help.md)");
    let mut term = screen(70, 6);
    paint(&mut feed, &mut term, Theme::Slate);
    let at = |x, y| feed.link_at(Position::new(x, y), Theme::Slate.palette());
    assert_eq!(at(7, 0), Some("https://example.org/a_(b)?x=2&y=3"));
    assert_eq!(at(40, 0), None);
    assert_eq!(at(9, 2), Some("HTTP://localhost:8080/a"));
    assert_eq!(at(5, 4), Some("docs/help.md"));
}

#[test]
fn nested_image_inside_link_restores_outer_target_and_ignores_empty_urls() {
    let mut feed = Feed::default();
    feed.markdown("[![badge](badge.png) docs](https://example.org) after");
    feed.user("[empty]()");
    let mut term = screen(100, 6);
    paint(&mut feed, &mut term, Theme::Slate);
    let buf = term.backend().buffer();
    let row_text =
        |y: u16| -> String { (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>() };
    let col = |row: &str, needle: &str| {
        let idx = row.find(needle).expect(needle);
        row[..idx].chars().count() as u16
    };
    let line = row_text(1);
    let at = |x, y| feed.link_at(Position::new(x, y), Theme::Slate.palette());
    assert_eq!(at(col(&line, "badge"), 1), Some("badge.png"));
    assert_eq!(at(col(&line, "docs"), 1), Some("https://example.org"));
    assert_eq!(at(col(&line, "after"), 1), None);
    let user_line = row_text(3);
    let empty_col = col(&user_line, "empty");
    assert_eq!(
        at(empty_col, 3),
        None,
        "empty link destination should not look or act clickable"
    );
    assert!(!buf[(empty_col, 3)].modifier.contains(Modifier::UNDERLINED));
}

#[test]
fn latex_stream_and_replay_render_but_copy_markdown() {
    let source = r"**Math** $x^2$ and \( \alpha + \beta \).

\[
\frac{1}{2}
\]

$$\sqrt{x_1}$$

```math
y^3
```

```latex
\pi
```

Cost $5 and $10, `$x^2$` and `\(y^3\)`.

```rust
// $z^2$ and \(z^2\)
```";
    for stream in [false, true] {
        let mut feed = Feed::default();
        if stream {
            feed.user("Explain");
            for chunk in source.split_inclusive(['$', '\\', '`']) {
                feed.delta(chunk);
            }
            feed.end_response();
        } else {
            feed.markdown(source);
        }
        let mut wide = screen(90, 35);
        paint(&mut feed, &mut wide, Theme::Slate);
        let text = contents(&wide);
        for expected in [
            "Math x² and α + β.",
            "½",
            "√x₁",
            "y³",
            "π",
            r"Cost $5 and $10, $x^2$ and \(y^3\).",
            r"// $z^2$ and \(z^2\)",
        ] {
            assert!(text.contains(expected), "{expected:?} missing: {text}");
        }
        feed.select(-1);
        assert_eq!(feed.selected(), Some(source));
    }
}

#[test]
fn latex_display_breaks_survive_paragraph_reflow() {
    let mut feed = Feed::default();
    feed.markdown("Before\n\\[x^2\\]\nAfter\n\n$2 + 2 = 4$ and \\$5\n\n```latex\ny^2");
    let mut screen = screen(54, 14);
    paint(&mut feed, &mut screen, Theme::Slate);
    let text = contents(&screen);
    assert!(text.contains("2 + 2 = 4 and $5"), "{text}");
    assert!(text.contains("y^2"), "{text}");
    assert!(text.contains("x²"), "{text}");
    assert!(
        !text.contains("Before x²") && !text.contains("x² After"),
        "{text}"
    );
}
