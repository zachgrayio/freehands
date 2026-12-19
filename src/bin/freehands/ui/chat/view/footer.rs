use super::{Color, DOT, Frame, Line, Palette, QUIT_HINT, Rect, Stylize, Ui};
use crate::ui::chat::feed::clean;
use unicode_width::UnicodeWidthStr;

// Track lengths exclude labels, percentages and cost.
const MAX_TRACK: usize = 20;
const RESOURCE_TEXT: usize = 10;
const MIN_PAIR: usize = 2 * (RESOURCE_TEXT + 3) + 2;

impl Ui {
    pub(super) fn footer(&mut self, f: &mut Frame, area: Rect, project: Rect, p: Palette) {
        self.context.area = Rect::default();
        self.context.label = Rect::default();
        if let Some(search) = &self.feed.search {
            let count = match search.count() {
                0 => "No matches".to_string(),
                1 => "1 message".to_string(),
                n => format!("{n} messages"),
            };
            f.render_widget(
                Line::from(vec![
                    "Search  ".fg(p.accent).bold(),
                    count.fg(p.text),
                    " · Esc close · ↑↓ scroll".fg(p.muted),
                ]),
                area,
            );
            self.project_row(f, project, p);
            return;
        }
        if self.feed.selected().is_some() {
            f.render_widget(
                "↑↓ Message · Enter copy · Esc cancel".fg(p.accent).bold(),
                area,
            );
            self.project_row(f, project, p);
            return;
        }
        let mut left = Line::from(vec![
            self.model.name.as_str().fg(p.muted),
            " ".into(),
            self.model.effort.as_str().fg(p.text),
        ]);
        if self.feed.is_scrolled() {
            left = Line::from("↓ Ctrl+End · latest".fg(p.accent));
        }
        let quitting = self.prompt.quit_armed();
        if quitting {
            left = Line::from(QUIT_HINT.fg(p.warn).bold());
        }
        let cost = if self.footer.is_empty() {
            String::new()
        } else {
            format!("  {}", self.footer)
        };
        let width = usize::from(area.width);
        let labels = if self.api_context {
            ["API-managed context 🧠", "API 🧠"]
        } else {
            ["self-managed context 🧠", "self 🧠"]
        };
        let keys = "F4 search";
        let suffix = cost.width() + 5;
        // Grow the context track without displacing the model or the last
        // three cells of each resource meter on compact terminals.
        let reserve = keys.len()
            + 2
            + left.width()
            + 2
            + if self.running.is_some() {
                MIN_PAIR + 2
            } else {
                0
            };
        let context = width
            .saturating_sub(reserve)
            .max(labels[0].width().min(width.saturating_sub(17)))
            .max(suffix + 6)
            .min(suffix + MAX_TRACK)
            .min(width);
        let right = width - context;
        let room = right.saturating_sub(2);
        if quitting && room < left.width() {
            f.render_widget(left, area);
            self.project_row(f, project, p);
            return;
        }
        if left.width() > room && !self.feed.is_scrolled() {
            left = Line::from(self.model.name.as_str().fg(p.muted));
        }
        let column = |x: usize, len: usize| {
            [area, project].map(|row| Rect {
                x: row.x.saturating_add(x as u16),
                width: len as u16,
                ..row
            })
        };
        let start = if room >= keys.len() + 2 + left.width() {
            let [top, bottom] = column(0, keys.len());
            f.render_widget(keys.fg(p.muted), top);
            if self.drawer.count() > 0 {
                f.render_widget(
                    format!("F2 · {} 👥", self.drawer.count()).fg(p.accent),
                    bottom,
                );
            } else {
                f.render_widget("? keys".fg(p.muted), bottom);
            }
            keys.len() + 2
        } else {
            0
        };
        // The lower row ends at the label, not at the (wider) context bar.
        let label = labels
            .into_iter()
            .find(|s| s.width() <= context)
            .unwrap_or_default();
        let label_x = width - label.width();
        let bottom = column(label_x, label.width())[1];
        f.render_widget(label.fg(p.muted), bottom);
        self.context.label = bottom;
        let available = label_x.saturating_sub(start + 2);
        let path = if self.running.is_some() && available >= 20 {
            self.project.width().min((available / 2).max(12))
        } else {
            available
        };
        // Share the command marker's column with CPU. Shorten long paths
        // before dropping a pair of meters that still fits beside the model.
        let max_path = room.saturating_sub(start + 2 + MIN_PAIR);
        let show_resources = self.running.is_some() && room >= start + left.width() + 2 + MIN_PAIR;
        let path = if show_resources {
            path.clamp(left.width(), max_path)
        } else {
            path
        };
        self.project_row(f, column(start, path)[1], p);
        let x = start + path + 2;
        f.render_widget(left, column(start, room - start)[0]);
        let middle = room.saturating_sub(x);
        if let Some(run) = &self.running
            && show_resources
        {
            let size = ((middle - 2) / 2).min(MAX_TRACK + RESOURCE_TEXT);
            for (offset, label, pct, color) in [
                (0, "CPU", run.cpu, p.warn),
                (size + 2, "RAM", run.ram, p.good),
            ] {
                let color = if run.finished { p.muted } else { color };
                f.render_widget(
                    resource(label, pct, size, color, p.edge),
                    column(x + offset, size)[0],
                );
            }
        }

        let space = available.saturating_sub(path + 2);
        if let Some(run) = &self.running
            && space >= 6
        {
            let yellow = if run.finished { p.muted } else { p.warn };
            let mut command = column(x, space)[1];
            let line = Line::from(format!("{DOT} {}", clean(&run.command))).fg(yellow);
            if line.width() > space {
                command.width -= 1;
                f.render_widget(
                    "…".fg(yellow),
                    Rect {
                        x: command.right(),
                        width: 1,
                        ..command
                    },
                );
            }
            f.render_widget(line, command);
        }
        let top = column(right, context)[0];
        self.context.area = top;
        let at = if self.api_context {
            self.context.limits.auto
        } else {
            self.context
                .limits
                .working_budget()
                .or(self.context.limits.auto)
        };
        let pct = self.percent.min(100);
        let color = match pct {
            0..65 if at.is_none_or(|n| self.context.used < n) => p.accent,
            0..85 => p.warn,
            _ => p.error,
        };
        let mut meter = Line::default();
        let cells = context.saturating_sub(suffix);
        if cells >= 6 {
            if let Some(n) = at.filter(|&n| n < self.window) {
                let pos = (cells as f64 * n as f64 / self.window as f64).round() as usize;
                let marker = pos.clamp(1, cells - 2);
                let used =
                    (cells as f64 * self.context.used as f64 / self.window as f64).round() as usize;
                for i in 0..cells {
                    meter.push_span(if i == marker {
                        "┃".fg(p.warn).bold()
                    } else if i < used {
                        "━".fg(color)
                    } else {
                        "━".fg(p.edge)
                    });
                }
                meter.push_span(" ");
            } else {
                bar(&mut meter, cells, pct as f64, color, p.edge);
            }
        }
        meter.push_span(format!("{pct:>3}%").bold().fg(color));
        meter.push_span(cost.fg(p.good));
        f.render_widget(meter.right_aligned(), top);
    }

    fn project_row(&self, f: &mut Frame, mut area: Rect, p: Palette) {
        let mut path = Line::from(self.project.as_str().fg(p.warn));
        if !area.is_empty() && self.project.width() > usize::from(area.width) {
            f.render_widget("…".fg(p.warn), Rect { width: 1, ..area });
            area.x += 1;
            area.width -= 1;
            path = path.right_aligned();
        }
        f.render_widget(path, area);
    }
}

fn bar(line: &mut Line<'static>, cells: usize, pct: f64, color: Color, edge: Color) {
    let used = (cells as f64 * pct.clamp(0.0, 100.0) / 100.0).round() as usize;
    line.push_span("━".repeat(used).fg(color));
    line.push_span("━".repeat(cells - used).fg(edge));
    line.push_span(" ");
}

fn resource(
    label: &'static str,
    pct: Option<f64>,
    width: usize,
    color: Color,
    edge: Color,
) -> Line<'static> {
    let mut line = Line::from(vec![label.fg(color), " ".into()]);
    bar(
        &mut line,
        width - RESOURCE_TEXT,
        pct.unwrap_or(0.0),
        color,
        edge,
    );
    let text = match pct {
        None => "—".into(),
        Some(p) if p > 0.0 && p < 0.05 => "<0.1%".into(),
        Some(p) if p < 99.95 => format!("{p:.1}%"),
        Some(_) => "100%".into(),
    };
    line.push_span(format!("{text:>5}").bold().fg(color));
    line
}
