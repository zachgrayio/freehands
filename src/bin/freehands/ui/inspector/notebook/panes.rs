//! Environment filtering and visible worksheet cell rendering.
use super::{Book, Syntax, clean, grid};
use crate::ui::shared::theme::Palette;
use freehands::shell::{InspectionState, NotebookState};
use itertools::Itertools;
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};
use std::sync::Arc;

impl Book {
    pub(super) fn environment(
        &mut self,
        state: &NotebookState,
        inspected: bool,
        saved: bool,
        p: Palette,
        buf: &mut Buffer,
    ) {
        let border = Block::new()
            .borders(ratatui::widgets::Borders::LEFT)
            .border_style(p.edge);
        let inner = border.inner(self.env).inner(Margin::new(1, 0));
        border.render(self.env, buf);
        let [filter, _, list] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(inner);
        self.filter_box = filter;
        let query = self.filter.to_lowercase();
        let placeholder = if self.filtering {
            format!("{}█", self.filter)
        } else if query.is_empty() {
            "Filter bindings…".into()
        } else {
            self.filter.clone()
        };
        Line::raw(placeholder)
            .bg(p.panel)
            .fg(if self.filtering { p.text } else { p.muted })
            .render(filter, buf);
        let mut lines = Vec::new();
        for group in ["Values", "Functions", "Modules", "Types"] {
            let mut items: Vec<_> = state
                .bindings
                .iter()
                .filter(|(kind, name, _)| {
                    kind == group && (query.is_empty() || name.to_lowercase().contains(&query))
                })
                .collect();
            if items.is_empty() {
                continue;
            }
            items.sort_by_key(|(_, name, _)| name);
            lines.push(Line::from(vec![
                group.fg(p.accent).bold(),
                format!("  {}", items.len()).fg(p.muted),
            ]));
            for (_, name, detail) in items {
                lines.push(Line::raw(clean(name)).fg(p.text));
                if !detail.is_empty() {
                    lines.push(Line::raw(format!("  {}", clean(detail))).fg(p.muted));
                }
            }
            lines.push(Line::default());
        }
        if lines.is_empty() {
            lines.push(
                Line::raw(if query.is_empty() && !state.live && inspected {
                    "Inspections run in fresh workers. Run a cell to keep bindings."
                } else if query.is_empty() && !state.live && saved {
                    "Saved results only. Bindings do not survive a restart."
                } else if query.is_empty() {
                    "No bindings yet"
                } else {
                    "No matches"
                })
                .fg(p.muted),
            );
        }
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
        self.env_scroll = self.env_scroll.min(
            text.line_count(list.width)
                .saturating_sub(list.height as usize)
                .min(65535) as u16,
        );
        text.scroll((self.env_scroll, 0)).render(list, buf);
    }

    pub(super) fn worksheet(
        &mut self,
        state: &NotebookState,
        reads: &InspectionState,
        saved: Option<&super::tabs::Saved>,
        area: Rect,
        p: Palette,
        buf: &mut Buffer,
    ) {
        self.headers.clear();
        self.controls.clear();
        if area.is_empty() {
            return;
        }
        if self.last != state.cells.len() {
            self.pages.retain(|&i, v| {
                state
                    .cells
                    .get(i)
                    .is_some_and(|cell| Arc::as_ptr(cell) == v.cell.as_ptr())
            });
        }
        // Inspection keys count down from usize::MAX, so a parallel read never
        // moves a live cell's fold, table page or grid job to a different index.
        let first = reads.total - reads.recent.len();
        if self.last != state.cells.len() || self.last_inspection != reads.total {
            self.folded
                .retain(|&i| i < state.cells.len() || (first..reads.total).contains(&!i));
            self.last = state.cells.len();
            self.last_inspection = reads.total;
        }
        if state.cells.is_empty()
            && reads.total == 0
            && state.running.is_none()
            && reads.running == 0
        {
            self.visible_code.clear();
            self.limit = 0;
            self.offset = 0;
            if let Some(saved) = saved {
                Paragraph::new(
                    vec![
                        Line::raw(format!(
                            "Saved preview · {} call{} · F6 full history",
                            saved.count,
                            if saved.count == 1 { "" } else { "s" }
                        ))
                        .fg(p.accent)
                        .bold(),
                        Line::raw("Previous session · not re-executed").fg(p.muted),
                        Line::default(),
                    ]
                    .into_iter()
                    .chain(
                        clean(&saved.code)
                            .lines()
                            .map(|line| Line::raw(line.to_owned())),
                    )
                    .chain([Line::default()])
                    .chain(
                        clean(&saved.output)
                            .lines()
                            .map(|line| Line::raw(line.to_owned()).fg(p.muted)),
                    )
                    .collect::<Vec<_>>(),
                )
                .wrap(Wrap { trim: false })
                .render(area, buf);
                return;
            }
            if !self.runtime.mode().is_notebook() {
                Paragraph::new("Run a command below. Each command starts fresh.\nF6 opens saved commands and output.")
                    .fg(p.muted).wrap(Wrap { trim: false }).render(area, buf);
                return;
            }
            Paragraph::new(vec![
                Line::raw("No live cells yet").bold(),
                Line::default(),
                Line::raw("Run a cell below or let the agent start the notebook.").fg(p.muted),
                Line::raw("History is saved. Bindings only live in this runtime.").fg(p.muted),
                Line::default(),
                Line::raw(format!("  {}", self.runtime.mode().editor().example)),
            ])
            .wrap(Wrap { trim: false })
            .render(area, buf);
            return;
        }
        // Each header occupies one row. Wrap code and results independently
        // so clicks stay aligned even when a cell wraps or is collapsed.
        let width = area.width.saturating_sub(4).max(1);
        let mut blocks = Vec::new();
        let mut cached = std::mem::take(&mut self.visible_code);
        // Work backwards from the tail. Do not rewrap the entire session on
        // every keystroke when the viewport contains only the last few cells.
        let mut height = 0usize;
        let visible_rows = usize::from(area.height)
            .saturating_sub(usize::from(state.running.is_some() || reads.running > 0));
        let inspections = reads
            .recent
            .iter()
            .enumerate()
            .rev()
            .map(|(i, cell)| (!(first + i), cell));
        let timeline = state
            .cells
            .iter()
            .enumerate()
            .rev()
            .merge_by(inspections, |(_, a), (_, b)| {
                a.completed_at >= b.completed_at
            });
        for (i, cell) in timeline {
            if height > self.offset + visible_rows + visible_rows.max(3) {
                break;
            }
            let closed = self.folded.contains(&i);
            let tag = if i >= state.cells.len() {
                if cell.failed {
                    "Inspect · error"
                } else {
                    "Inspect · isolated"
                }
                .into()
            } else if cell.failed {
                "Error".into()
            } else if !self.runtime.mode().is_notebook() {
                "Latest command".into()
            } else {
                format!("[{}]", i + 1)
            };
            let who = if cell.user {
                "You".into()
            } else if cell.title.is_empty() {
                "Agent".into()
            } else {
                format!("Agent · {}", clean(&cell.title))
            };
            let header = Line::from(vec![
                if closed { "▸ " } else { "▾ " }.fg(p.muted),
                tag.fg(if cell.failed { p.error } else { p.accent }).bold(),
                format!("  {who}").fg(p.text),
                format!("  {} ms", cell.elapsed.as_millis()).fg(p.muted),
            ]);
            let mut lines = Vec::new();
            let mut table = grid::Grid::default();
            if !closed {
                // Reuse token boundaries across keystrokes. A pop can replace
                // the cell at the same index, so compare identity as well.
                let entry = cached
                    .remove(&i)
                    .filter(|(old, _)| old.as_ptr() == Arc::as_ptr(cell))
                    .unwrap_or_else(|| {
                        (
                            Arc::downgrade(cell),
                            Syntax::notebook(&clean(&cell.code), self.runtime.mode()),
                        )
                    });
                lines.extend(entry.1.lines(p));
                self.visible_code.insert(i, entry);
                if let Some(result) = &cell.table
                    && width >= 12
                {
                    let update = self
                        .pages
                        .get(&i)
                        .filter(|v| v.cell.as_ptr() == Arc::as_ptr(cell));
                    let page = update.map(|v| v.page).unwrap_or_default();
                    table = grid::render(
                        result,
                        page,
                        update.map(|v| v.rows.as_slice()),
                        width.into(),
                        p,
                    );
                } else if !cell.output.trim().is_empty() {
                    lines.push(Line::default());
                    lines.extend(clean(&cell.output).lines().map(|s| {
                        Line::raw(s.to_owned()).fg(if cell.failed { p.error } else { p.muted })
                    }));
                }
            }
            let text = Paragraph::new(lines).wrap(Wrap { trim: false });
            let count = if closed { 0 } else { text.line_count(width) };
            let block_height = 1 + count + table.height() + usize::from(!closed);
            height += block_height;
            blocks.push((i, height, header, text, count, table));
        }
        self.limit = height.saturating_sub(visible_rows);
        self.offset = self.offset.min(self.limit);
        let start = self.limit - self.offset;
        let end = start + visible_rows;
        for (i, bottom, header, text, count, table) in blocks.into_iter().rev() {
            let top = height - bottom;
            if top >= end {
                break;
            }
            if top >= start {
                let y = area.y + (top - start) as u16;
                self.headers.push((y, i));
                header.render(Rect::new(area.x, y, area.width, 1), buf);
            }
            // Paint the table separately: paragraph wrapping would shift columns.
            let origin = top + count + 1;
            let first = origin.max(start);
            let table_end = origin + table.height();
            let last = table_end.min(end);
            if first < last {
                let rect = Rect::new(
                    area.x + 3,
                    area.y + (first - start) as u16,
                    width,
                    (last - first) as u16,
                );
                let skip = first - origin;
                for (mut hit, action) in table.controls {
                    if (skip..skip + usize::from(rect.height)).contains(&usize::from(hit.y)) {
                        hit.x += rect.x;
                        hit.y = rect.y + (hit.y - skip as u16);
                        self.controls.push((hit, i, action));
                    }
                }
                Widget::render(
                    ratatui::widgets::Table::new(table.rows.into_iter().skip(skip), table.widths)
                        .column_spacing(0),
                    rect,
                    buf,
                );
                let status = table_end - table.footer.len();
                for (offset, line) in table.footer.into_iter().enumerate() {
                    let y = status + offset;
                    if (first..last).contains(&y) {
                        line.render(
                            Rect::new(rect.x, rect.y + (y - first) as u16, width, 1),
                            buf,
                        );
                    }
                }
            }
            let first = (top + 1).max(start);
            let last = (top + 1 + count).min(end);
            if first < last && area.width > 4 {
                let rect = Rect::new(
                    area.x + 3,
                    area.y + (first - start) as u16,
                    width,
                    (last - first) as u16,
                );
                text.scroll(((first - top - 1) as u16, 0)).render(rect, buf);
            }
        }
        if reads.running > 0 {
            Line::raw(format!(
                "Inspecting · {} active · isolated workers",
                reads.running
            ))
            .fg(p.accent)
            .bg(p.base)
            .render(Rect::new(area.x, area.bottom() - 1, area.width, 1), buf);
        } else if let Some((title, since)) = &state.running {
            let spin = ["|", "/", "-", "\\"][(since.elapsed().as_millis() / 200 % 4) as usize];
            Line::raw(format!(
                "{spin} Running · {:.1}s  {}",
                since.elapsed().as_secs_f32(),
                clean(title)
            ))
            .fg(p.accent)
            .bg(p.base)
            .render(Rect::new(area.x, area.bottom() - 1, area.width, 1), buf);
        }
    }
}
