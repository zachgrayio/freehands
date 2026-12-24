//! Measure and paint one page in either viewport, keeping footer controls
//! aligned on partial pages and when the top of a table is clipped.
use super::{Action, Page, ROWS, page::available};
use crate::ui::shared::clean;
use crate::ui::shared::theme::Palette;
use freehands_code_mode::TablePreview;
use ratatui::{
    prelude::*,
    widgets::{Cell, Row},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(in crate::ui) struct Grid {
    pub(super) rows: Vec<Row<'static>>,
    pub(super) widths: Vec<Constraint>,
    pub(super) footer: Vec<Line<'static>>,
    controls: Vec<(Rect, Action)>,
}

impl Grid {
    /// Return controls in table-relative coordinates for the host to hit-test.
    pub fn draw(self, buf: &mut Buffer, rect: Rect, skip: usize) -> Vec<(Rect, Action)> {
        let footer = self.rows.len();
        Widget::render(
            ratatui::widgets::Table::new(self.rows.into_iter().skip(skip), self.widths)
                .column_spacing(0),
            rect,
            buf,
        );
        for (i, line) in self.footer.into_iter().enumerate() {
            if let Some(y) = (footer + i).checked_sub(skip)
                && y < usize::from(rect.height)
            {
                line.render(
                    Rect {
                        y: rect.y + y as u16,
                        height: 1,
                        ..rect
                    },
                    buf,
                );
            }
        }
        self.controls
    }

    pub fn height(&self) -> usize {
        self.rows.len() + self.footer.len()
    }
}

fn plain(value: &str) -> String {
    clean(value).replace('\n', "↵").replace('\t', "⇥")
}

pub(super) fn fit(value: &str, width: usize, right: bool) -> String {
    if width == 0 {
        return String::new();
    }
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
    let pad = " ".repeat(width.saturating_sub(size));
    if right {
        text.insert_str(0, &pad);
    } else {
        text.push_str(&pad);
    }
    text
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Preview { expanded: bool },
    Cache,
}

impl Source {
    // The inline preview is bounded by the wire protocol. Never expand the
    // worksheet's file-backed cache or allocate for total_rows here.
    pub(super) fn capacity(self, available: usize) -> usize {
        match self {
            Self::Preview { expanded: true } => available,
            _ => available.min(ROWS),
        }
    }
}

pub(in crate::ui) fn render(
    grid: &TablePreview,
    page: Page,
    loaded: Option<&[Vec<Option<String>>]>,
    width: usize,
    p: Palette,
) -> Grid {
    render_page(grid, page, loaded, width, p, Source::Cache)
}
pub(super) fn render_page(
    grid: &TablePreview,
    page: Page,
    loaded: Option<&[Vec<Option<String>>]>,
    width: usize,
    p: Palette,
    source: Source,
) -> Grid {
    use crossterm::event::KeyCode as Key;
    let mut controls = Vec::new();
    let preview = matches!(source, Source::Preview { .. });
    let count = if preview {
        grid.rows.len()
    } else {
        available(grid)
    };
    let first = page.row.min(count.saturating_sub(1));
    let rows = loaded.unwrap_or_else(|| &grid.rows[..source.capacity(grid.rows.len())]);
    let last = first + rows.len();
    let start = page.column.min(grid.columns.len().saturating_sub(1));
    let mut lines = vec![Vec::<Cell>::new(); rows.len() + 2];
    let mut widths = Vec::new();
    let mut left = width;
    let mut end = start;
    for (index, heading) in grid.columns.iter().enumerate().skip(start) {
        if left == 0 {
            break;
        }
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
            fit(&label, size.saturating_sub(indicator.width()), false)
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
    lines.resize(source.capacity(count) + 2, Vec::new());
    let mut actions = Line::default();
    let enabled = [start > 0, end < grid.columns.len(), first > 0, last < count];
    let y = lines.len() as u16 + 1;
    if enabled.contains(&true) {
        // Even the narrowest inline table (12 cells) leaves room for More/Less.
        let compact = preview && count > ROWS && width < 17;
        let step = if compact { 1 } else { 3 };
        for (i, key) in [Key::Left, Key::Right, Key::Up, Key::Down]
            .into_iter()
            .enumerate()
        {
            if enabled[i] {
                controls.push((Rect::new(i as u16 * step, y, step, 1), Action::Move(key)));
            }
        }
        for (symbol, enabled) in ["◀", "▶", "▲", "▼"].into_iter().zip(enabled) {
            actions.push_span(
                (if compact {
                    symbol.to_owned()
                } else {
                    format!(" {symbol} ")
                })
                .fg(if enabled { p.accent } else { p.muted })
                .bg(p.panel),
            );
        }
    }
    let cut = grid.total_rows > count || grid.total_columns > grid.columns.len();
    let export = if cut { " CSV preview " } else { " CSV " };
    if !preview && actions.width() + export.width() <= width {
        controls.push((
            Rect::new(actions.width() as u16, y, export.width() as u16, 1),
            Action::Export,
        ));
        actions.push_span(export.underlined().fg(p.accent).bg(p.panel));
    }
    if let Source::Preview { expanded } = source
        && count > ROWS
    {
        let label = if expanded {
            "▴ Show less"
        } else {
            "▸ Show more"
        };
        let x = actions.width() + usize::from(!actions.spans.is_empty());
        let label = if x + label.width() <= width {
            label
        } else if expanded {
            "Less"
        } else {
            "More"
        };
        if x + label.width() <= width {
            if x != 0 {
                actions.push_span(" ");
            }
            controls.push((
                Rect::new(x as u16, y, label.width() as u16, 1),
                Action::ToggleRows,
            ));
            actions.push_span(label.fg(p.accent));
        }
    }
    let pages = count.div_ceil(source.capacity(count).max(1));
    let page = if pages > 1 {
        format!(" · p{}/{pages}", first / ROWS + 1)
    } else {
        String::new()
    };
    let status = if preview && count < grid.total_rows {
        format!("{range}{page} · preview · /code for full grid")
    } else if count < grid.total_rows {
        format!("{range}{page} · {count} cached")
    } else {
        format!("{range}{page}")
    };
    let status = if status.width() <= width {
        status
    } else {
        format!("{} rows{page}", grid.total_rows)
    };
    if start < end && (!preview || start > 0 || end < grid.total_columns) {
        actions.push_span(format!(" {}–{end}/{} cols", start + 1, grid.total_columns).fg(p.muted));
    }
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
