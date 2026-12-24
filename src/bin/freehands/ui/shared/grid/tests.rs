use super::{InlineGrid, Page, ROWS, render, render::fit};
use crossterm::event::KeyCode as Key;
use freehands_code_mode::TablePreview;
use ratatui::prelude::*;
#[test]
fn inline_grid_pages_and_sorts_only_the_bounded_preview() {
    let mut grid = InlineGrid::new(std::sync::Arc::new(TablePreview {
        columns: vec!["number".into()],
        numeric: vec![true],
        rows: (0..9).rev().map(|n| vec![Some(n.to_string())]).collect(),
        cached_rows: 1000,
        total_rows: 1000,
        total_columns: 1,
        ..Default::default()
    }));
    let mut term = Terminal::new(ratatui::backend::TestBackend::new(60, 13)).expect("terminal");
    let mut draw = |g: &InlineGrid| {
        term.draw(|f| {
            g.draw(
                f,
                f.area(),
                0,
                crate::ui::shared::theme::Theme::Slate.palette(),
            )
        })
        .expect("draw");
        term.backend()
            .buffer()
            .content
            .chunks(60)
            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
    };
    let s = draw(&grid);
    assert!(s[2].contains('8') && s[8].contains("preview") && !s[9].contains("CSV"));
    assert!(grid.click(0, 0));
    assert!(draw(&grid)[2].contains('0'));
    assert!(grid.click(9, 9));
    assert!(draw(&grid)[2].contains('6'));
    assert!(!grid.click(9, 9));
    // Repaint without changing the page, then cycle descending → unsorted.
    assert!(draw(&grid)[2].contains('6'));
    assert!(draw(&grid)[9].contains("Show more"));
    assert!(grid.click(15, 9));
    let expanded = draw(&grid);
    assert_eq!(grid.height(), 13);
    assert!(expanded[2].contains('0') && expanded[10].contains('8'));
    assert!(expanded[11].contains("1–9/1000 rows") && !expanded[11].contains("p1/"));
    assert!(expanded[12].contains("Show less") && !expanded[12].contains('▼'));
    assert!(grid.click(0, 0));
    let reversed = draw(&grid);
    assert!(reversed[2].contains('8') && reversed[10].contains('0'));
    assert!(grid.click(3, 12));
    assert_eq!(grid.height(), 10);
    assert!(draw(&grid)[2].contains('8'));
    assert!(draw(&grid)[2].contains('8'));
    assert!(grid.click(0, 0));
    assert!(draw(&grid)[2].contains('8'));
    assert!(grid.click(9, 9));
    assert!(draw(&grid)[2].contains('2'));
}

#[test]
fn sorted_columns_reuse_rows_reserve_header_space_and_never_invert_ranges() {
    let grid = TablePreview {
        columns: vec!["note".into(), "id".into()],
        rows: vec![vec![Some("x".into()), None]; 7],
        total_columns: 2,
        total_rows: 7,
        ..Default::default()
    };
    let p = crate::ui::shared::theme::Theme::Light.palette();
    let mut page = Page::default();
    page.sort(0);
    assert_eq!(
        render(&grid, page, None, 40, p).widths[0],
        Constraint::Length(5)
    );
    let sorted = page;
    page.step(Key::Right, &grid);
    assert!(page.same_rows(sorted));
    page.step(Key::Down, &grid);
    assert!(!page.same_rows(sorted));
    let empty = render(&grid, page, Some(&[]), 40, p);
    assert!(empty.footer[0].to_string().starts_with("0 rows"));
    let empty = render(&TablePreview::default(), Page::default(), None, 40, p);
    assert!(!empty.footer[1].to_string().contains("cols"));
}

#[test]
fn column_width_is_stable_when_the_longest_value_is_on_another_page() {
    let grid = TablePreview {
        columns: vec!["note".into()],
        rows: vec![vec![Some("x".into())]; 6],
        widths: vec![24],
        cached_rows: 7,
        total_columns: 1,
        total_rows: 7,
        ..Default::default()
    };
    let p = crate::ui::shared::theme::Theme::Light.palette();
    let mut page = Page::default();
    let first = render(&grid, page, None, 40, p);
    assert_eq!(first.widths, [Constraint::Length(24)]);
    page.step(Key::Down, &grid);
    let last = render(&grid, page, Some(&[vec![Some("界".repeat(12))]]), 40, p);
    assert_eq!(first.widths, last.widths);
}

#[test]
fn underline_stops_at_the_header_label() {
    let grid = TablePreview {
        columns: vec!["note".into()],
        rows: vec![vec![Some("a much longer value".into())]],
        total_rows: 1,
        total_columns: 1,
        ..Default::default()
    };
    let palette = crate::ui::shared::theme::Theme::Light.palette();
    let data = render(&grid, Page::default(), None, 40, palette);
    let area = Rect::new(0, 0, 40, data.height() as u16);
    let mut buf = Buffer::empty(area);
    Widget::render(
        ratatui::widgets::Table::new(data.rows, data.widths).column_spacing(0),
        area,
        &mut buf,
    );
    for x in 0..area.width {
        assert_eq!(buf[(x, 0)].modifier.contains(Modifier::UNDERLINED), x < 4);
    }
}

#[test]
fn pages_wide_and_tall_results_without_splitting_values() {
    let grid = TablePreview {
        columns: vec!["name".into(), "long_column".into(), "last".into()],
        rows: vec![vec![Some("界\tx\ny".into()), None, Some("42".into())]; 7],
        numeric: vec![false, false, true],
        widths: vec![],
        cached_rows: 0,
        total_rows: 80,
        total_columns: 3,
    };
    let palette = crate::ui::shared::theme::Theme::Light.palette();
    let mut page = Page::default();
    let draw = |page: Page| {
        let data = render(
            &grid,
            page,
            Some(&grid.rows[page.row..(page.row + ROWS).min(7)]),
            60,
            palette,
        );
        let area = Rect::new(0, 0, 60, data.height() as u16);
        let mut buf = Buffer::empty(area);
        Widget::render(
            ratatui::widgets::Table::new(data.rows, data.widths).column_spacing(0),
            area,
            &mut buf,
        );
        let row: String = buf
            .content
            .iter()
            .skip(120)
            .take(60)
            .map(|cell| cell.symbol())
            .collect();
        (row, data.footer[0].to_string())
    };
    assert!(draw(page).0.contains("⇥x↵y"));
    assert_eq!(fit("界界界", 4, false), "界… ");
    page.step(Key::Right, &grid);
    page.step(Key::Down, &grid);
    let (row, footer) = draw(page);
    assert!(row.contains("NULL"));
    assert!(row.trim_end().ends_with("42"));
    assert!(footer.contains("7–7/80 rows · p2/2"));
}

#[test]
fn page_counts_include_rows_beyond_the_text_preview() {
    let grid = TablePreview {
        columns: vec!["n".into()],
        total_columns: 1,
        total_rows: 10003,
        cached_rows: 10003,
        ..Default::default()
    };
    let mut page = Page::default();
    page.step(Key::End, &grid);
    assert_eq!(page.row, 10002);
    let data = render(
        &grid,
        page,
        Some(&[vec![Some("10002".into())]]),
        80,
        crate::ui::shared::theme::Theme::Light.palette(),
    );
    assert!(
        data.footer[0]
            .to_string()
            .contains("10003–10003/10003 rows · p1668/1668")
    );
    page.step(Key::Home, &grid);
    assert_eq!(page.row, 0);
}

#[test]
fn clipping_preserves_footer_and_table_relative_hit_rows() {
    let table = TablePreview {
        columns: vec!["n".into()],
        rows: vec![vec![Some("1".into())]; ROWS + 1],
        total_rows: ROWS + 1,
        total_columns: 1,
        ..Default::default()
    };
    let p = crate::ui::shared::theme::Theme::Slate.palette();
    let grid = render(&table, Page::default(), None, 48, p);
    let skip = grid.height() - 2;
    let rect = Rect::new(4, 3, 48, 2);
    let mut buf = Buffer::empty(rect);
    let controls = grid.draw(&mut buf, rect, skip);
    assert_eq!(buf[(rect.x, rect.y)].symbol(), "1");
    let (hit, _) = controls
        .iter()
        .find(|(_, action)| matches!(action, super::Action::Move(Key::Down)))
        .expect("next page");
    let y = rect.y + hit.y - skip as u16;
    assert_eq!(y, rect.y + 1);
    assert_eq!(buf[(rect.x + hit.x + 1, y)].symbol(), "▼");
}

#[test]
fn narrow_sorted_grid_does_not_underflow() {
    let table = TablePreview {
        columns: vec!["界".into()],
        rows: vec![vec![Some("界".into())]],
        total_rows: 1,
        total_columns: 1,
        ..Default::default()
    };
    let p = crate::ui::shared::theme::Theme::Slate.palette();
    let mut page = Page::default();
    for _ in 0..3 {
        page.sort(0);
        for width in 0..=2 {
            let grid = render(&table, page, None, width, p);
            let area = Rect::new(0, 0, width as u16, grid.height() as u16);
            let mut buf = Buffer::empty(area);
            grid.draw(&mut buf, area, 0);
            if width == 1 && page.sorted() {
                assert!(matches!(buf[(0, 0)].symbol(), "↑" | "↓"));
            }
        }
    }
    assert_eq!(fit("nonempty", 0, true), "");
}

#[test]
fn inline_expansion_stays_clickable_on_narrow_and_clipped_grids() {
    let table = TablePreview {
        columns: vec![
            "station".into(),
            "region".into(),
            "temp_c".into(),
            "wind_kmh".into(),
        ],
        total_columns: 4,
        total_rows: 12,
        rows: vec![vec![None; 4]; 12],
        ..Default::default()
    };
    let mut grid = InlineGrid::new(std::sync::Arc::new(table));
    let mut term = Terminal::new(ratatui::backend::TestBackend::new(12, 2)).expect("terminal");
    for (height, label) in [(10, "More"), (16, "Less")] {
        assert_eq!(grid.height(), height);
        term.draw(|f| {
            grid.draw(
                f,
                f.area(),
                height - 2,
                crate::ui::shared::theme::Theme::Slate.palette(),
            )
        })
        .expect("draw");
        let row: String = term.backend().buffer().content[12..]
            .iter()
            .map(|c| c.symbol())
            .collect();
        let (before, _) = row.split_once(label).expect("expansion control");
        assert!(grid.click(before.chars().count() as u16, height - 1));
    }
    assert_eq!(grid.height(), 10);
}
