//! Only injected into the disposable benchmark copy, not a production module.
use super::*;
use crate::ui::theme::Theme;
use ratatui::backend::TestBackend;
use std::time::Instant;

#[cfg(feature = "stats_alloc")]
#[global_allocator]
static COUNT: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;
#[cfg(feature = "tikv-jemallocator")]
#[global_allocator]
static JEMALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[derive(Copy, Clone, Debug, PartialEq)]
enum Mode {
    Baseline,
    Cells,
    Wrap,
    Both,
}
impl Default for Mode {
    fn default() -> Self {
        match std::env::var("PROBE_MODE").as_deref() {
            Ok("cells") => Self::Cells,
            Ok("wrap") => Self::Wrap,
            Ok("both") => Self::Both,
            _ => Self::Baseline,
        }
    }
}
#[derive(Default)]
pub(super) struct Cache {
    mode: Mode,
    key: Option<(Palette, u16, u16)>,
    slots: Vec<Option<Entry>>,
    hits: usize,
    misses: usize,
}
struct Entry {
    row: usize,
    cut: usize,
    wrap: Option<(Line<'static>, Vec<Line<'static>>, Style)>,
    cells: Option<Buffer>,
}
impl Cache {
    pub(super) fn invalidate(&mut self, index: usize) {
        for entry in &mut self.slots {
            if entry.as_ref().is_some_and(|e| e.row >= index) {
                *entry = None;
            }
        }
    }
    pub(super) fn setup(&mut self, p: Palette, area: Rect, eligible: bool) -> bool {
        if self.mode == Mode::Baseline || !eligible || !(8..=256).contains(&area.width) {
            return false;
        }
        let key = Some((p, area.width, area.height));
        if self.key != key {
            self.slots.clear();
            self.slots
                .resize_with((2 * usize::from(area.height)).min(256), || None);
            self.key = key;
        }
        true
    }
    pub(super) fn draw(
        &mut self,
        f: &mut Frame,
        rect: Rect,
        row: &Row,
        index: usize,
        cut: usize,
        p: Palette,
    ) -> bool {
        let slot = index % self.slots.len();
        if self.slots[slot].as_ref().is_none_or(|e| e.row != index) {
            if row.line.spans.len() > 128
                || row
                    .line
                    .spans
                    .iter()
                    .map(|s| s.content.len())
                    .sum::<usize>()
                    > 4096
            {
                return false;
            }
            self.misses += 1;
            let wrap = if matches!(self.mode, Mode::Wrap | Mode::Both) {
                let (prefix, text, style) = row.parts(p);
                let width = rect.width - prefix.width() as u16;
                let lines = ratatui_textwrap::algorithms::paragraph::wrap_line(&text, width, false);
                Some((prefix, lines, style))
            } else {
                None
            };
            self.slots[slot] = Some(Entry {
                row: index,
                cut,
                wrap,
                cells: None,
            });
        } else {
            self.hits += 1;
        }
        let entry = self.slots[slot].as_mut().unwrap();
        if let Some(cells) = &entry.cells
            && entry.cut == cut
            && cells.area.height == rect.height
        {
            let dst = f.buffer_mut();
            for (y, src) in rect
                .rows()
                .zip(cells.content.chunks_exact(rect.width as usize))
            {
                let start = dst.index_of(rect.x, y.y);
                dst.content[start..start + src.len()].clone_from_slice(src);
            }
            return true;
        }
        let temporary;
        let prefix = if let Some((prefix, _, _)) = &entry.wrap {
            temporary = None;
            prefix
        } else {
            let (prefix, body) = row.view(p, rect.width);
            temporary = Some((prefix, body));
            &temporary.as_ref().unwrap().0
        };
        let indent = prefix.width() as u16;
        if matches!(row.kind, Kind::User | Kind::Continuation) {
            f.buffer_mut().set_style(rect, Style::new().bg(p.panel));
        }
        if matches!(row.kind, Kind::Rail | Kind::Branch) {
            for y in rect.rows() {
                f.render_widget(" │".fg(p.edge), Rect::new(rect.x, y.y, indent, 1));
            }
        }
        if cut == 0 {
            f.render_widget(prefix, Rect::new(rect.x, rect.y, indent, 1));
        }
        let inner = Rect::new(rect.x + indent, rect.y, rect.width - indent, rect.height);
        if let Some((_, lines, style)) = &entry.wrap {
            // Paint prepared lines directly: Paragraph's unwrapped path still allocates.
            let buf = f.buffer_mut();
            buf.set_style(inner, *style);
            for (y, line) in inner.rows().zip(lines.iter().skip(cut)) {
                let mut x = y.x;
                for g in line.styled_graphemes(Style::default()) {
                    let width = unicode_width::UnicodeWidthStr::width(g.symbol) as u16;
                    if width == 0 {
                        continue;
                    }
                    if x >= inner.right() {
                        break;
                    }
                    buf[(x, y.y)].set_symbol(g.symbol).set_style(g.style);
                    x += width;
                }
            }
        } else {
            f.render_widget(temporary.unwrap().1.scroll((cut as u16, 0)), inner);
        }
        if self.mode != Mode::Wrap {
            let mut cells = Buffer::empty(rect);
            Clipped::copy(rect, f.buffer_mut(), &mut cells);
            entry.cells = Some(cells);
            entry.cut = cut;
        }
        true
    }
}

type Surface = Terminal<TestBackend>;
fn surface(w: u16, h: u16) -> Surface {
    Terminal::new(TestBackend::new(w, h)).unwrap()
}
fn paint(t: &mut Surface, feed: &mut Feed, theme: Theme) {
    let p = theme.palette();
    t.draw(|f| {
        let r = f.area();
        f.render_widget(Block::new().bg(p.base).fg(p.text), r);
        feed.draw(f, r, p);
    })
    .unwrap();
}
fn fixture(mode: Mode, pages: usize) -> Feed {
    let mut feed = Feed::default();
    feed.viewport.cache.mode = mode;
    for i in 0..pages * 20 {
        let parts = vec![
            format!("{i:08} ").dark_gray(),
            "render ".bold(),
            "cached viewport ".cyan(),
            "with unicode 日本語 and normal punctuation. ".into(),
            "Example of a long styled line that wraps to the next row without truncating any text or repeating its prefix.".into(),
        ];
        feed.push(Kind::Rail, Line::from(parts));
    }
    feed
}
fn exercise(feed: &mut Feed, i: usize) {
    match i {
        0 => {
            feed.user("User 🥑 text e\u{301} tabs\t  spaces");
            feed.markdown(
                "**formatted text** and `code`.\n\n```rust\nfn f() { println!(\"ok\"); }\n```",
            );
        }
        1 => feed.tool("Command", "printf 'ok'"),
        2 => feed.tool_result("ok", "one\ntwo\nthree\nfour\nfive"),
        3 => feed.inline_diff("M src/main.rs +1 -1\n@@\n-old\n+new\n".to_string().into()),
        4 => feed.inline_diff(String::new().into()),
        5 => feed.line("replacement"),
        6 => feed.select(-1),
        7 => feed.deselect(),
        8 => {
            feed.toggle_search();
            feed.search.as_mut().unwrap().editor.insert_str("text");
        }
        9 => feed.toggle_search(),
        10 => {
            feed.line("deeply clipped text, 中文 ".repeat(1200));
        }
        11 => feed.scroll(Scroll::First),
        12 => feed.scroll(Scroll::Latest),
        13 => {
            feed.line("new line");
            feed.markdown("  **text** 😀 end");
        }
        _ => feed.scroll(Scroll::Lines(if i % 12 < 6 { -1 } else { 1 })),
    }
}
#[test]
fn compare_cells() {
    for mode in [Mode::Cells, Mode::Wrap, Mode::Both] {
        let (mut a, mut b) = (fixture(Mode::Baseline, 2), fixture(mode, 2));
        for (w, h) in [(120, 40), (40, 18), (13, 21), (121, 39)] {
            let (mut left, mut right) = (surface(w, h), surface(w, h));
            for i in 0..36 {
                if i == 24 {
                    a.scroll(Scroll::First);
                    b.scroll(Scroll::First);
                }
                exercise(&mut a, i);
                exercise(&mut b, i);
                for _ in 0..2 {
                    let p = if i % 8 < 4 {
                        Theme::Slate
                    } else {
                        Theme::Paper
                    };
                    paint(&mut left, &mut a, p);
                    paint(&mut right, &mut b, p);
                    let (x, y) = (left.backend().buffer(), right.backend().buffer());
                    if let Some(k) = x.content.iter().zip(&y.content).position(|(a, b)| a != b) {
                        panic!(
                            "{mode:?} {w}x{h} step {i} cell {k}: {:?} vs {:?}",
                            x.content[k], y.content[k]
                        );
                    }
                }
            }
        }
        assert!(b.viewport.cache.hits > 0);
    }
}

#[derive(Default, Clone, Copy)]
struct Sample {
    ns: u64,
    frame: u64,
    allocations: usize,
    reallocs: usize,
    bytes: usize,
    live: isize,
}
fn measure(t: &mut Surface, feed: &mut Feed) -> Sample {
    let mut stats = Sample::default();
    let start = Instant::now();
    t.draw(|f| {
        let p = Theme::Slate.palette();
        let area = f.area();
        f.render_widget(Block::new().bg(p.base).fg(p.text), area);
        #[cfg(feature = "stats_alloc")]
        let region = stats_alloc::Region::new(COUNT);
        let then = Instant::now();
        feed.draw(f, area, p);
        stats.ns = then.elapsed().as_nanos() as u64;
        #[cfg(feature = "stats_alloc")]
        {
            let d = region.change();
            stats.allocations = d.allocations;
            stats.reallocs = d.reallocations;
            stats.bytes = d.bytes_allocated;
            stats.live = d.bytes_allocated as isize - d.bytes_deallocated as isize;
        }
    })
    .unwrap();
    stats.frame = start.elapsed().as_nanos() as u64;
    stats
}
fn report(pages: usize, feed: &Feed, work: &str, samples: &mut [Sample]) {
    let mode = feed.viewport.cache.mode;
    let n = samples.len();
    samples.sort_unstable_by_key(|s| s.ns);
    let mid = samples[n / 2].ns;
    let tail = samples[(n * 95).div_ceil(100) - 1].ns;
    samples.sort_unstable_by_key(|s| s.frame);
    let frame = samples[n / 2].frame;
    let mean = |get: fn(&Sample) -> usize| samples.iter().map(get).sum::<usize>() as f64 / n as f64;
    let live = samples.iter().map(|s| s.live).sum::<isize>();
    let slots = feed.viewport.cache.slots.iter().flatten().count();
    let allocator = if cfg!(feature = "stats_alloc") {
        "counts"
    } else if cfg!(feature = "tikv-jemallocator") {
        "jemalloc"
    } else {
        "system"
    };
    let hwm = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<usize>().ok())
        })
        .unwrap_or_default();
    println!(
        "ROW,{allocator},{mode:?},{pages},{work},{n},{mid},{tail},{frame},{:.2},{:.2},{:.2},{live},{slots},{hwm}",
        mean(|s| s.allocations),
        mean(|s| s.reallocs),
        mean(|s| s.bytes)
    );
}
#[test]
#[ignore = "benchmark only"]
fn viewport_bench() {
    let mode = Mode::default();
    let sizes = std::env::var("PROBE_SIZES").unwrap_or_else(|_| "10,100,1000,10000".into());
    for pages in sizes.split(',').map(|p| p.parse::<usize>().unwrap()) {
        let mut feed = fixture(mode, pages);
        let mut t = surface(120, 40);
        let mut first = [measure(&mut t, &mut feed)];
        assert_eq!(feed.viewport.total(), pages * 40);
        report(pages, &feed, "cold", &mut first);
        for workload in ["static", "scroll", "page", "append", "offscreen", "mixed"] {
            feed.scroll(Scroll::Latest);
            if workload == "offscreen" {
                feed.scroll(Scroll::First);
            }
            if workload == "mixed" {
                for _ in 0..5 {
                    feed.user("Look at the current session changes");
                    feed.tool("Check status", "git status --short");
                    feed.tool_result("Done", "M file.rs\nM README.md");
                    feed.markdown("**Found** 2 changes. A `helper` and its docs.\n\n```rust\nfn helper() -> bool { true }\n```");
                }
            }
            paint(&mut t, &mut feed, Theme::Slate);
            let mut samples = Vec::with_capacity(160);
            for i in 0..160 {
                match workload {
                    "scroll" => feed.scroll(Scroll::Lines(-1)),
                    "page" => feed.scroll(if i % 16 < 8 {
                        Scroll::PageUp
                    } else {
                        Scroll::PageDown
                    }),
                    "append" | "offscreen" => feed.push(
                        Kind::Rail,
                        Line::from(vec![
                            "delta ".bold(),
                            format!("{i} 新しい streamed text {}", "content ".repeat(18)).into(),
                        ]),
                    ),
                    _ => {}
                }
                samples.push(measure(&mut t, &mut feed));
            }
            assert!(feed.viewport.cache.slots.len() <= 80);
            report(pages, &feed, workload, &mut samples);
        }
        let mut changed = surface(92, 40);
        let mut resized = [measure(&mut changed, &mut feed)];
        report(pages, &feed, "resize", &mut resized);
    }
}
