//! Navigation and exact ordering over a result. No file or viewport ownership.
use super::ROWS;
use freehands_code_mode::TablePreview;

#[derive(Default, Clone, Copy)]
pub(in crate::ui) struct Page {
    pub(super) row: usize,
    pub(super) column: usize,
    pub(super) sort: Option<(usize, bool)>,
}

impl Page {
    pub(in crate::ui) fn sort(&mut self, index: usize) {
        self.row = 0;
        self.sort = match self.sort {
            Some((column, true)) if column == index => None,
            Some((column, false)) if column == index => Some((index, true)),
            _ => Some((index, false)),
        };
    }

    pub(in crate::ui) fn row(self) -> usize {
        self.row
    }
    pub(in crate::ui) fn sorted(self) -> bool {
        self.sort.is_some()
    }
    /// Visible rows after applying this page's sort and vertical offset.
    pub(in crate::ui) fn rows(self, grid: &TablePreview) -> Vec<Vec<Option<String>>> {
        self.rows_with_limit(grid, ROWS)
    }
    pub(super) fn rows_with_limit(
        self,
        grid: &TablePreview,
        limit: usize,
    ) -> Vec<Vec<Option<String>>> {
        self.ordered(grid)
            .into_iter()
            .skip(self.row)
            .take(limit)
            .map(<[_]>::to_vec)
            .collect()
    }

    pub(in crate::ui) fn ordered(self, grid: &TablePreview) -> Vec<&[Option<String>]> {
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

    pub(in crate::ui) fn same_rows(self, other: Self) -> bool {
        self.row == other.row && self.sort == other.sort
    }

    pub(in crate::ui) fn step(&mut self, key: crossterm::event::KeyCode, grid: &TablePreview) {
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

pub(super) fn available(grid: &TablePreview) -> usize {
    grid.cached_rows.max(grid.rows.len())
}

#[cfg(test)]
#[test]
fn preserves_large_integer_order() {
    assert!(compare_numbers(&(u128::MAX - 1).to_string(), &u128::MAX.to_string()).is_lt());
}
