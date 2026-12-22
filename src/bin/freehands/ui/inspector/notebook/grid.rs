//! One bounded page per result. The transcript is never parsed as a table.
use super::clean;
use crate::ui::shared::theme::Palette;
use freehands_code_mode::TablePreview;
use ratatui::{
    prelude::*,
    widgets::{Cell, Row},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default, Clone, Copy)]
pub(super) struct Page {
    row: usize,
    column: usize,
    sort: Option<(usize, bool)>,
}

const ROWS: usize = freehands_code_mode::PAGE_ROWS;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Move(crossterm::event::KeyCode),
    Sort(usize),
    Export,
}

#[derive(Default)]
pub(super) struct Grid {
    pub rows: Vec<Row<'static>>,
    pub widths: Vec<Constraint>,
    pub footer: Vec<Line<'static>>,
    pub controls: Vec<(Rect, Action)>,
}

impl Grid {
    pub fn height(&self) -> usize {
        self.rows.len() + self.footer.len()
    }
}

impl Page {
    pub(super) fn sort(&mut self, index: usize) {
        self.row = 0;
        self.sort = match self.sort {
            Some((column, true)) if column == index => None,
            Some((column, false)) if column == index => Some((index, true)),
            _ => Some((index, false)),
        };
    }

    fn ordered(self, grid: &TablePreview) -> Vec<&[Option<String>]> {
        use std::cmp::Ordering;
        let mut rows: Vec<_> = grid.rows.iter().map(Vec::as_slice).collect();
        if let Some((column, descending)) = self.sort.filter(|(i, _)| *i < grid.columns.len()) {
            let numeric = grid.numeric.get(column) == Some(&true);
            rows.sort_by(|a, b| match (&a[column], &b[column]) {
                (None, None) => Ordering::Equal,
                (None, _) => Ordering::Greater,
                (_, None) => Ordering::Less,
                (Some(a), Some(b)) => {
                    let order = if numeric {
                        compare_numbers(a, b)
                    } else {
                        a.cmp(b)
                    };
                    if descending { order.reverse() } else { order }
                }
            });
        }
        rows
    }

    pub(super) fn same_rows(self, other: Self) -> bool {
        self.row == other.row && self.sort == other.sort
    }

    fn csv(self, grid: &TablePreview, out: &mut impl std::io::Write) -> std::io::Result<()> {
        // Quote every non-null value, including empty strings. A bare empty field is NULL.
        fn record<'a>(
            out: &mut impl std::io::Write,
            fields: impl Iterator<Item = Option<&'a str>>,
        ) -> std::io::Result<()> {
            for (index, field) in fields.enumerate() {
                if index != 0 {
                    out.write_all(b",")?;
                }
                if let Some(value) = field {
                    out.write_all(b"\"")?;
                    for (i, part) in value.split('"').enumerate() {
                        if i != 0 {
                            out.write_all(b"\"\"")?;
                        }
                        out.write_all(part.as_bytes())?;
                    }
                    out.write_all(b"\"")?;
                }
            }
            out.write_all(b"\r\n")
        }
        record(out, grid.columns.iter().map(|s| Some(s.as_str())))?;
        for row in self.ordered(grid) {
            record(out, row.iter().map(Option::as_deref))?;
        }
        Ok(())
    }

    pub(super) fn export(self, grid: &TablePreview) -> std::io::Result<std::path::PathBuf> {
        use std::io::Write;
        let home =
            std::env::home_dir().ok_or_else(|| std::io::Error::other("No home directory"))?;
        let downloads = home.join("Downloads");
        let dir = if downloads.is_dir() { downloads } else { home };
        let name = format!(
            "freehands-preview-{}.csv",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let path = dir.join(name);
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        {
            let mut out = std::io::BufWriter::new(&mut tmp);
            self.csv(grid, &mut out)?;
            out.flush()?;
        }
        tmp.persist_noclobber(&path)?;
        Ok(path)
    }

    pub(super) fn load(
        self,
        cell: &freehands::shell::NotebookCell,
        export: bool,
    ) -> anyhow::Result<(Vec<Vec<Option<String>>>, String)> {
        use std::io::{BufRead, Read};
        let grid = cell
            .table
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No grid"))?;
        let mut full = TablePreview {
            columns: grid.columns.clone(),
            numeric: grid.numeric.clone(),
            total_columns: grid.total_columns,
            total_rows: grid.total_rows,
            ..Default::default()
        };
        if self.sort.is_none() && !export && self.row.saturating_add(ROWS) <= grid.rows.len() {
            return Ok((grid.rows[self.row..self.row + ROWS].to_vec(), String::new()));
        }
        if let Some(path) = &cell.table_file {
            let input = std::io::BufReader::new(
                std::fs::File::open(path)?.take(freehands_code_mode::TABLE_BYTES as u64),
            );
            let single_page = self.sort.is_none() && !export;
            let first = if single_page { self.row } else { 0 };
            let limit = if single_page { ROWS } else { grid.cached_rows };
            full.rows = input
                .lines()
                .skip(first)
                .take(limit)
                .map(|line| {
                    let row: Vec<Option<String>> = serde_json::from_str(&line?)?;
                    anyhow::ensure!(row.len() == grid.columns.len(), "Invalid result row");
                    Ok(row)
                })
                .collect::<anyhow::Result<_>>()?;
            anyhow::ensure!(
                full.rows.len() == limit.min(grid.cached_rows.saturating_sub(first)),
                "Incomplete result cache"
            );
            if single_page {
                return Ok((full.rows, String::new()));
            }
        } else {
            full.rows.clone_from(&grid.rows);
        }
        if export {
            let path = self.export(&full)?;
            return Ok((
                vec![],
                format!(
                    "Saved {} of {} rows: {}",
                    full.rows.len(),
                    grid.total_rows,
                    path.display()
                ),
            ));
        }
        let rows = self
            .ordered(&full)
            .into_iter()
            .skip(self.row)
            .take(ROWS)
            .map(<[_]>::to_vec)
            .collect();
        Ok((rows, String::new()))
    }

    pub(super) fn step(&mut self, key: crossterm::event::KeyCode, grid: &TablePreview) {
        use crossterm::event::KeyCode as Key;
        match key {
            Key::Up => self.row = self.row.saturating_sub(ROWS),
            Key::Home => self.row = 0,
            Key::End => self.row = available(grid).saturating_sub(1) / ROWS * ROWS,
            Key::Down if self.row + ROWS < available(grid) => self.row += ROWS,
            Key::Left => self.column = self.column.saturating_sub(1),
            Key::Right if self.column + 1 < grid.columns.len() => self.column += 1,
            _ => (),
        }
    }
}

// Keep large integral and fixed-scale decimal values exact instead of rounding to f64.
fn compare_numbers(a: &str, b: &str) -> std::cmp::Ordering {
    let fixed = |s: &str| s.replace('.', "").parse::<i128>();
    if let (Ok(x), Ok(y)) = (a.parse::<f64>(), b.parse::<f64>()) {
        let cmp = x.total_cmp(&y);
        if cmp.is_eq()
            && let (Ok(x), Ok(y)) = (a.parse::<u128>(), b.parse::<u128>())
        {
            return x.cmp(&y);
        }
        if cmp.is_eq()
            && a.split_once('.').map(|(_, s)| s.len()) == b.split_once('.').map(|(_, s)| s.len())
            && let (Ok(x), Ok(y)) = (fixed(a), fixed(b))
        {
            return x.cmp(&y);
        }
        return cmp;
    }
    a.cmp(b)
}

fn plain(value: &str) -> String {
    clean(value).replace('\n', "↵").replace('\t', "⇥")
}

fn fit(value: &str, width: usize, right: bool) -> String {
    let mut size = value.width();
    let mut text = String::new();
    if size > width {
        size = 1;
        for part in value.graphemes(true) {
            let next = size + part.width();
            if next > width {
                break;
            }
            text.push_str(part);
            size = next;
        }
        text.push('…');
    } else {
        text.push_str(value);
    }
    let pad = " ".repeat(width - size);
    if right {
        text.insert_str(0, &pad);
    } else {
        text.push_str(&pad);
    }
    text
}

fn available(grid: &TablePreview) -> usize {
    grid.cached_rows.max(grid.rows.len())
}

pub(super) fn render(
    grid: &TablePreview,
    page: Page,
    loaded: Option<&[Vec<Option<String>>]>,
    width: usize,
    p: Palette,
) -> Grid {
    use crossterm::event::KeyCode as Key;
    let mut controls = Vec::new();
    let count = available(grid);
    let first = page.row.min(count.saturating_sub(1));
    let rows = loaded.unwrap_or_else(|| &grid.rows[..ROWS.min(grid.rows.len())]);
    let last = first + rows.len();
    let start = page.column.min(grid.columns.len().saturating_sub(1));
    let mut lines = vec![Vec::<Cell>::new(); rows.len() + 2];
    let mut widths = Vec::new();
    let mut left = width;
    let mut end = start;
    for (index, heading) in grid.columns.iter().enumerate().skip(start) {
        let label = plain(heading);
        let values: Vec<_> = rows
            .iter()
            .map(|row| row[index].as_deref().map(plain))
            .collect();
        let numeric = grid.numeric.get(index) == Some(&true);
        let indicator = match page.sort {
            Some((i, desc)) if i == index => {
                if desc {
                    "↓"
                } else {
                    "↑"
                }
            }
            _ => "",
        };
        let natural = grid
            .widths
            .get(index)
            .copied()
            .unwrap_or_else(|| {
                grid.rows
                    .iter()
                    .map(|row| row[index].as_deref().map_or(4, |v| plain(v).width()))
                    .max()
                    .unwrap_or(0)
            })
            .max(label.width() + indicator.width())
            .max(3);
        if index != start {
            if left < 3 + natural.min(8) {
                break;
            }
            widths.push(Constraint::Length(3));
            for (i, line) in lines.iter_mut().enumerate() {
                line.push(Cell::from(if i == 1 { "─┼─" } else { " │ " }).fg(p.edge));
            }
            left -= 3;
        }
        let size = natural.min(left);
        controls.push((
            Rect::new((width - left) as u16, 0, size as u16, 1),
            Action::Sort(index),
        ));
        let title = format!(
            "{indicator}{}",
            fit(&label, size - indicator.width(), false)
        );
        widths.push(Constraint::Length(size as u16));
        // Style the label span, not the full sortable column or its padding.
        lines[0].push(Cell::from(
            Span::raw(title.trim_end().to_owned())
                .bold()
                .underlined()
                .fg(p.accent),
        ));
        lines[1].push(Cell::from("─".repeat(size)).fg(p.edge));
        for (line, value) in lines[2..].iter_mut().zip(values) {
            line.push(Cell::from(match value {
                Some(s) => fit(&s, size, numeric).fg(p.text),
                None => fit("NULL", size, numeric).italic().fg(p.muted),
            }));
        }
        left -= size;
        end += 1;
        if left < 6 {
            break;
        }
    }
    let range = if rows.is_empty() {
        "0 rows".into()
    } else {
        format!("{}–{last}/{} rows", first + 1, grid.total_rows)
    };
    // Keep the navigation strip stationary on the short final page.
    lines.resize(count.min(ROWS) + 2, Vec::new());
    let mut actions = Line::default();
    let enabled = [start > 0, end < grid.columns.len(), first > 0, last < count];
    let y = lines.len() as u16 + 1;
    if enabled.contains(&true) {
        for (i, key) in [Key::Left, Key::Right, Key::Up, Key::Down]
            .into_iter()
            .enumerate()
        {
            if enabled[i] {
                controls.push((Rect::new(i as u16 * 3, y, 3, 1), Action::Move(key)));
            }
        }
        for (symbol, enabled) in ["◀", "▶", "▲", "▼"].into_iter().zip(enabled) {
            actions.push_span(
                format!(" {symbol} ")
                    .fg(if enabled { p.accent } else { p.muted })
                    .bg(p.panel),
            );
        }
    }
    let cut = grid.total_rows > count || grid.total_columns > grid.columns.len();
    let export = if cut { " CSV preview " } else { " CSV " };
    if actions.width() + export.width() <= width {
        controls.push((
            Rect::new(actions.width() as u16, y, export.width() as u16, 1),
            Action::Export,
        ));
        actions.push_span(export.underlined().fg(p.accent).bg(p.panel));
    }
    let pages = count.div_ceil(ROWS);
    let page = if pages > 1 {
        format!(" · p{}/{pages}", first / ROWS + 1)
    } else {
        String::new()
    };
    let status = if count < grid.total_rows {
        format!("{range}{page} · {count} cached")
    } else {
        format!("{range}{page}")
    };
    let status = if status.width() <= width {
        status
    } else {
        format!("{} rows{page}", grid.total_rows)
    };
    actions.push_span(format!(" {}–{end}/{} cols", start + 1, grid.total_columns).fg(p.muted));
    let footer = vec![
        Line::raw(status).fg(if cut { p.warn } else { p.muted }),
        actions,
    ];
    Grid {
        rows: lines.into_iter().map(Row::new).collect(),
        widths,
        footer,
        controls,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode as Key;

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
        assert!(compare_numbers(&(u128::MAX - 1).to_string(), &u128::MAX.to_string()).is_lt());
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
    fn sort_and_export_use_all_rows_and_preserve_fields() {
        let grid = TablePreview {
            columns: vec!["id".into(), "note".into()],
            numeric: vec![true, false],
            widths: vec![],
            rows: vec![
                vec![Some("10".into()), Some("a,\"b\"\nc".into())],
                vec![None, Some(String::new())],
                vec![Some("2".into()), None],
            ],
            cached_rows: 0,
            total_rows: 3,
            total_columns: 2,
        };
        let mut page = Page::default();
        page.sort(0);
        let mut csv = Vec::new();
        page.csv(&grid, &mut csv).expect("stream CSV");
        assert_eq!(
            std::str::from_utf8(&csv).expect("UTF-8"),
            "\"id\",\"note\"\r\n\"2\",\r\n\"10\",\"a,\"\"b\"\"\nc\"\r\n,\"\"\r\n"
        );
        page.sort(0);
        assert_eq!(page.ordered(&grid)[0][0].as_deref(), Some("10"));
        page.sort(0);
        assert_eq!(page.ordered(&grid)[1][0], None);
    }
}
