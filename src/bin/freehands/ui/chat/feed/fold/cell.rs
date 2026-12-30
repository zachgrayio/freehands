//! Alternate rendering of the same logical rows as classic chat. Never execute Markdown.
use super::{Content, Fold, Output, Palette, Section, preview_line, segment, syntax, wrap};
use crate::ui::shared::grid::InlineGrid;
use freehands::shell::ToolMode;
use ratatui::prelude::*;
use std::sync::OnceLock;

pub(super) struct Cell {
    pub(super) mode: ToolMode,
    pub(super) user: bool,
    pub(super) syntax: OnceLock<syntax::Cell>,
    pub(super) number: Option<usize>,
    pub(super) grid: Option<InlineGrid>,
    pub(super) tree: Option<Box<super::processes::Tree>>,
    pub(super) collapsed: bool,
    source_all: bool,
    result_all: bool,
    source: Preview,
    result: Preview,
}

impl Cell {
    pub(super) fn new(mode: ToolMode, user: bool) -> Self {
        Self {
            mode,
            user,
            syntax: OnceLock::new(),
            number: None,
            grid: None,
            tree: None,
            collapsed: !user,
            source_all: false,
            result_all: false,
            source: Preview::default(),
            result: Preview::default(),
        }
    }
}

// The last measured offset doubles as the end of a truncated preview. Never
// pass the unwrapped tail of a large result to the renderer.
#[derive(Default)]
struct Preview {
    rows: usize,
    more: bool,
}
impl Preview {
    fn measure(text: &str, width: u16, starts: &mut Vec<usize>, all: bool) -> Self {
        const LIMIT: usize = 8;
        starts.clear();
        wrap(
            text,
            width,
            starts,
            if all { usize::MAX } else { LIMIT + 1 },
        );
        Self {
            rows: if all {
                starts.len()
            } else {
                starts.len().min(LIMIT)
            },
            more: starts.len() > LIMIT,
        }
    }
    fn height(&self) -> usize {
        self.rows + usize::from(self.more)
    }
    fn link(&self, row: usize) -> bool {
        self.more && row == self.rows
    }
}

// Only remove the runner's final success/exit marker. Reset and cancellation
// diagnostics are meaningful results and must remain visible.
fn body(text: &str) -> (&str, bool) {
    if let Some((body, tag)) = text.rsplit_once("\n[")
        && let Some((action, code)) = tag.strip_suffix(']').and_then(|t| t.rsplit_once(' '))
        && code.parse::<i32>().is_ok()
        && matches!(action, "new notebook" | "cell" | "eval" | "inspect")
    {
        return (body, action == "inspect");
    }
    (text, false)
}

pub(super) fn layout(command: &mut Section, output: Option<&mut Output>, width: u16) -> usize {
    let cell = command.notebook.as_mut().expect("tool provider");
    if cell.collapsed {
        return 1;
    }
    let width = width.saturating_sub(5);
    let processes = cell.tree.as_mut().map_or(0, |tree| tree.layout(width));
    let syntax = cell
        .syntax
        .get_or_init(|| syntax::Cell::notebook(&command.text, cell.mode));
    cell.source = Preview::measure(&syntax.text, width, &mut command.starts, cell.source_all);
    if width >= 12
        && let Some(grid) = &cell.grid
    {
        cell.result = Preview {
            rows: grid.height(),
            more: false,
        };
        return 2 + cell.source.height() + grid.height() + processes;
    }
    cell.result = output.map_or_else(Preview::default, |out| {
        Preview::measure(body(&out.text).0, width, &mut out.starts, cell.result_all)
    });
    2 + cell.source.height() + cell.result.height() + processes
}

pub(super) fn toggle(command: &mut Section, offset: usize, x: u16, width: u16) -> Option<usize> {
    let cell = command.notebook.as_mut()?;
    if offset == 0 {
        cell.collapsed = !cell.collapsed;
        return Some(0);
    }
    let row = offset - 1;
    if row == cell.source.height() + cell.result.height()
        && let Some(tree) = &mut cell.tree
    {
        tree.toggle();
        return Some(offset);
    }
    if cell.source.link(row) {
        cell.source_all = !cell.source_all;
        return Some(0);
    }
    if let Some(i) = row.checked_sub(cell.source.height())
        && width >= 17
        && x >= 5
        && let Some(grid) = &mut cell.grid
        && grid.click(x - 5, i)
    {
        // Reveal from the header when the table grows or shrinks.
        return Some(if grid.height() == cell.result.rows {
            offset
        } else {
            1 + cell.source.height()
        });
    }
    if let Some(i) = row.checked_sub(cell.source.height())
        && cell.result.link(i)
    {
        cell.result_all = !cell.result_all;
        return Some(1 + cell.source.height());
    }
    None
}

impl Fold {
    pub(super) fn draw_cell(
        &self,
        f: &mut Frame,
        rect: Rect,
        cut: usize,
        p: Palette,
        handle: Rect,
    ) {
        let Content::Tool {
            command,
            output,
            titled,
            status: usage,
            ..
        } = &self.content
        else {
            return;
        };
        let cell = command.notebook.as_ref().expect("tool provider");
        let (result, isolated) = output.as_ref().map_or(("", false), |out| body(&out.text));
        let failed = output.as_ref().is_some_and(|out| out.failed);
        let grid = cell.grid.as_ref().filter(|_| rect.width >= 17);
        if let Some(g) = grid {
            let origin = 1 + cell.source.height();
            let first = origin.max(cut);
            let end = (origin + g.height()).min(cut + usize::from(rect.height));
            if first < end {
                g.draw(
                    f,
                    Rect::new(
                        rect.x + 5,
                        rect.y + (first - cut) as u16,
                        rect.width - 5,
                        (end - first) as u16,
                    ),
                    first - origin,
                    p,
                );
            }
        }
        for (i, row) in (cut..).zip(rect.rows()) {
            let mut line = Line::default();
            if i == 0 {
                // Only the header under the restore handle loses columns.
                // Leave the wrapped source and cached row heights untouched.
                let mut row = row;
                if row.intersects(handle) {
                    row.width -= row.intersection(handle).width;
                }
                line.push_span(if cell.collapsed { " ▸ " } else { " ▾ " }.fg(p.muted));
                line.push_span(cell.mode.label().fg(p.accent).bold());
                if let Some(n) = cell.number {
                    line.push_span(format!(" {:<5}", format!("[{n}]")).fg(p.accent));
                } else {
                    line.push_span("      ");
                }
                line.push_span(" ");
                if output.is_none()
                    && let Some(dot) = usage.spinner()
                {
                    line.push_span(dot.fg(p.accent));
                } else {
                    line.push_span(" ");
                }
                line.push_span(" ");
                let live_time;
                let status = if output.is_none() {
                    if let Some(elapsed) = usage.elapsed() {
                        live_time = super::status::format_duration(elapsed.as_secs_f64());
                        live_time.as_str()
                    } else {
                        ""
                    }
                } else if failed {
                    "error"
                } else {
                    self.title
                        .rsplit_once(" · exit ")
                        .and_then(|(_, s)| s.split_once(" · "))
                        .map_or("", |(_, time)| time)
                };
                let status_text = format!("{status:>7}");
                let room = usize::from(row.width).saturating_sub(
                    line.width() + status_text.len() + if *titled { 14 } else { 3 },
                );
                let mut end = usage.compact(room, p);
                if end.width() > 0 || !status.is_empty() {
                    end.push_span(status_text.fg(if failed { p.error } else { p.muted }));
                }
                let mut width = row.width;
                if end.width() > 0 && end.width() + line.width() + 2 <= usize::from(width) {
                    width -= end.width() as u16 + 1;
                    f.render_widget(end.right_aligned(), row);
                }
                if *titled {
                    preview_line(&mut line, self.label(), width, p.muted);
                } else if cell.collapsed {
                    preview_line(&mut line, &command.text, width, p.muted);
                }
                if isolated {
                    preview_line(&mut line, " · isolated", width, p.muted);
                }
                f.render_widget(line, Rect { width, ..row });
                continue;
            }
            let n = i - 1;
            let mut line = Line::from("  │  ".fg(p.edge));
            if let Some(index) = n.checked_sub(cell.source.height() + cell.result.height()) {
                let Some(tree) = &cell.tree else { continue };
                tree.draw(f, row, index, usage.spinner(), p);
                continue;
            } else if cell.source.link(n) {
                line.push_span(
                    if cell.source_all {
                        "▴ Less code"
                    } else {
                        "▸ Show all code"
                    }
                    .fg(p.accent),
                );
            } else if n < cell.source.rows {
                if let Some(syntax) = cell.syntax.get() {
                    let text = segment(&syntax.text, &command.starts, n);
                    syntax.draw(&mut line, command.starts[n], text.len(), p);
                }
            } else if let Some(out) = output {
                let n = n - cell.source.height();
                if grid.is_some() {
                    continue;
                }
                if cell.result.link(n) {
                    line.push_span(
                        if cell.result_all {
                            "▴ Less output"
                        } else {
                            "▸ Show all output"
                        }
                        .fg(p.accent),
                    );
                } else if n < cell.result.rows {
                    super::push_text(
                        &mut line,
                        segment(result, &out.starts, n),
                        if failed { p.error } else { p.muted },
                    );
                } else {
                    continue;
                }
            } else {
                continue;
            }
            f.render_widget(line, row);
        }
    }
}
